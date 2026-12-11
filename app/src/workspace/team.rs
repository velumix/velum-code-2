//! Team Room (`ViewKind::Team`): the War Room + bot group chat.
//!
//! One live place to watch every bot work together. Bots post decisions,
//! progress and questions (mid-turn through the `team_post` host tool or
//! with `say`/`ask`/`decide` velum-actions); an @mention from the user or
//! an `ask` from a teammate wakes the addressed bot for a short room reply
//! that the backend posts straight back here. Runs, board moves, handoffs
//! and delegations are mirrored as compact activity lines so conversation
//! and decisions stay readable. Presence is derived from live threads,
//! automation runs and in-flight room replies.
use chrono::{Local, NaiveDate, TimeZone as _};
use gpui::*;
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    text::TextView,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use super::bots::bot_initials;
use crate::backend::{self, BotProfile, TeamMessage, TeamRequest};
use crate::panels::{bot_color, folder_name};
use crate::workspace::relative_time;
use crate::{markdown_style, palette as c, ViewKind, Workspace, MONO};

/// Consecutive chat messages from one author within this window render as
/// one group (avatar and name once).
const GROUP_WINDOW: u64 = 300;
/// Activity lines (runs, board moves) are summaries; long run notes are cut.
const ACTIVITY_CHARS: usize = 280;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeamFilter {
    All,
    Chat,
    Decisions,
    Activity,
    Errors,
}

impl TeamFilter {
    const ALL: [Self; 5] = [
        Self::All,
        Self::Chat,
        Self::Decisions,
        Self::Activity,
        Self::Errors,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "Everything",
            Self::Chat => "Conversation",
            Self::Decisions => "Decisions",
            Self::Activity => "Activity",
            Self::Errors => "Errors",
        }
    }

    fn matches(self, kind: &str) -> bool {
        match self {
            Self::All => true,
            Self::Chat => matches!(kind, "chat" | "decision" | "system"),
            Self::Decisions => kind == "decision",
            Self::Activity => matches!(kind, "run" | "board" | "handoff" | "delegate"),
            Self::Errors => kind == "error",
        }
    }
}

/// Icon, accent color and verb for one activity line.
fn activity_style(kind: &str) -> (IconName, Hsla, &'static str) {
    match kind {
        "run" => (IconName::Cpu, c::accent(), "run"),
        "board" => (IconName::LayoutDashboard, c::green(), "board"),
        "handoff" => (IconName::Replace, c::purple(), "handoff"),
        "delegate" => (IconName::Plus, c::purple(), "delegated"),
        "error" => (IconName::TriangleAlert, c::red(), "error"),
        _ => (IconName::Bell, c::yellow(), "note"),
    }
}

fn local_date(ts: u64) -> Option<NaiveDate> {
    Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt| dt.date_naive())
}

fn day_label(day: NaiveDate) -> String {
    let today = Local::now().date_naive();
    if day == today {
        "Today".into()
    } else if Some(day) == today.pred_opt() {
        "Yesterday".into()
    } else {
        day.format("%A, %B %-d").to_string()
    }
}

fn clock(ts: u64) -> String {
    Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt| dt.format("%-I:%M %p").to_string())
        .unwrap_or_default()
}

fn clip(text: &str, chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= chars {
        flat
    } else {
        format!("{}…", flat.chars().take(chars).collect::<String>())
    }
}

/// Bolds `@Name` mentions of known bots so they stand out in Markdown.
fn emphasize_mentions(text: &str, bots: &[BotProfile]) -> String {
    let mut out = text.to_owned();
    for bot in bots {
        let tag = format!("@{}", bot.name);
        if out.contains(&tag) {
            out = out.replace(&tag, &format!("**{tag}**"));
        }
    }
    out
}

fn avatar(label: String, color: Hsla, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_semibold()
        .text_color(c::bg())
        .child(label)
}

impl Workspace {
    /// Entering the room: load messages plus everything presence needs.
    pub(crate) fn open_team(&mut self, cx: &mut Context<Self>) {
        self.team_confirm_clear = false;
        if self.bots_view.is_none() {
            self.load_bots(cx);
        }
        if self.automation_view.is_none() {
            self.load_automations(cx);
        }
        self.team_last_id = None;
        self.load_team(cx);
    }

    pub(crate) fn load_team(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        self.team_loading = true;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::team_view(&app, TeamRequest::List { workspace }));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.team_loading = false;
                match res {
                    Ok(view) => this.apply_team_view(view),
                    Err(err) => {
                        this.team_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Stores a fresh room snapshot; new messages pin the feed to the bottom
    /// and count as seen while the room is open.
    fn apply_team_view(&mut self, view: backend::TeamView) {
        let newest = view.messages.last().map(|m| m.id.clone());
        if newest != self.team_last_id {
            self.team_last_id = newest;
            self.team_scroll.scroll_to_bottom();
        }
        if self.view == ViewKind::Team {
            self.team_seen_ts = view.messages.iter().map(|m| m.ts).max().unwrap_or(0);
        }
        self.team_view_data = Some(view);
    }

    /// Unread room messages (anyone but you) for the sidebar badge.
    pub(crate) fn team_badge(&self) -> Option<String> {
        if self.view == ViewKind::Team {
            return None;
        }
        let count = self
            .team_view_data
            .as_ref()
            .map(|v| {
                v.messages
                    .iter()
                    .filter(|m| m.ts > self.team_seen_ts && m.author_id != "user")
                    .count()
            })
            .unwrap_or(0);
        (count > 0).then(|| count.to_string())
    }

    fn bot_replying(&self, bot_id: &str) -> bool {
        self.team_view_data
            .as_ref()
            .is_some_and(|v| v.replying.iter().any(|id| id == bot_id))
    }

    /// Live presence for one bot: (working, current activity).
    fn bot_presence(&self, bot_id: &str) -> (bool, Option<String>) {
        if self.bot_replying(bot_id) {
            return (true, Some("Replying in the room".into()));
        }
        if let Some(thread) = self
            .threads
            .iter()
            .find(|t| t.running && t.bot_id.as_deref() == Some(bot_id))
        {
            return (true, Some(thread.title.to_string()));
        }
        if let Some(run) = self.automation_view.as_ref().and_then(|v| {
            v.snapshot
                .runs
                .iter()
                .find(|r| r.status == "running" && r.bot_id == bot_id)
        }) {
            return (true, Some(run.task.clone()));
        }
        (false, None)
    }

    fn run_team_mutation(&mut self, request: TeamRequest, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::team_view(&app, request));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(view) => this.apply_team_view(view),
                    Err(err) => {
                        this.team_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn clear_team_room(&mut self, cx: &mut Context<Self>) {
        if !self.team_confirm_clear {
            self.team_confirm_clear = true;
            self.team_notice = Some((
                "Clear this room's history? Click Confirm clear. Board tasks and runs are not affected.".into(),
                false,
            ));
            cx.notify();
            return;
        }
        self.team_confirm_clear = false;
        self.team_notice = Some(("Team room cleared.".into(), false));
        let workspace = self.workspace_path();
        self.run_team_mutation(TeamRequest::Clear { workspace }, cx);
    }

    /// Bots @mentioned in `text`, in roster order.
    fn mentioned_bots<'a>(&self, bots: &'a [BotProfile], text: &str) -> Vec<&'a BotProfile> {
        let lower = text.to_lowercase();
        bots.iter()
            .filter(|b| b.enabled && lower.contains(&format!("@{}", b.name.to_lowercase())))
            .collect()
    }

    /// Composer submit: post to the room. The backend wakes every
    /// @mentioned bot (at most three) for a reply that lands right here.
    pub(crate) fn send_team_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.team_input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.team_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.team_confirm_clear = false;
        let bots = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default();
        let mentioned: Vec<BotProfile> = self
            .mentioned_bots(&bots, &text)
            .into_iter()
            .take(3)
            .cloned()
            .collect();
        self.team_notice = None;
        let workspace = self.workspace_path();
        self.run_team_mutation(
            TeamRequest::Post {
                workspace,
                author_id: "user".into(),
                author_name: "You".into(),
                text,
                mentions: mentioned.iter().map(|b| b.id.clone()).collect(),
            },
            cx,
        );
        cx.notify();
    }

    fn insert_mention(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.team_input.read(cx).value().to_owned();
        let sep = if current.is_empty() || current.ends_with(' ') {
            ""
        } else {
            " "
        };
        self.team_input.update(cx, |s, cx| {
            s.set_value(format!("{current}{sep}@{name} "), window, cx)
        });
        cx.notify();
    }

    /// Opens (or creates) the 1:1 chat thread for a bot.
    fn open_bot_chat(&mut self, bot: BotProfile, cx: &mut Context<Self>) {
        if let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.bot_id.as_deref() == Some(bot.id.as_str()))
        {
            self.select(ix, cx);
        } else {
            self.pending_bot = Some(bot);
            self.new_thread(cx);
        }
        self.show_view(ViewKind::Chat, cx);
    }

    /// Left rail: who is on the team, what each bot is doing right now and
    /// the last thing it said.
    fn team_presence_rail(
        &self,
        bots: &[BotProfile],
        messages: &[TeamMessage],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let working = bots.iter().filter(|b| self.bot_presence(&b.id).0).count();
        let mut rail = v_flex()
            .id("team-presence-scroll")
            .w(px(248.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(c::border())
            .bg(c::surface())
            .p_2()
            .gap_1()
            .child(
                h_flex()
                    .px_1()
                    .pb_1()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child(format!("TEAM · {}", bots.len())),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(if working > 0 {
                                c::green()
                            } else {
                                c::text_muted()
                            })
                            .child(if working > 0 {
                                format!("{working} active")
                            } else {
                                "all idle".into()
                            }),
                    ),
            );
        if bots.is_empty() {
            rail = rail.child(
                v_flex()
                    .p_2()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .text_color(c::text_muted())
                            .child("No bots yet. Create specialists in Bots Studio and they show up here, ready to @mention."),
                    )
                    .child(
                        Button::new("team-create-bot")
                            .primary()
                            .xsmall()
                            .label("Open Bots Studio")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_view(ViewKind::Bots, cx)
                            })),
                    ),
            );
        }
        for (ix, bot) in bots.iter().enumerate() {
            let (is_working, activity) = self.bot_presence(&bot.id);
            let accent = bot_color(&bot.color);
            let mention_name = bot.name.clone();
            let chat_bot = bot.clone();
            let last_said = messages
                .iter()
                .rev()
                .find(|m| m.author_id == bot.id && matches!(m.kind.as_str(), "chat" | "decision"));
            let status = if !bot.enabled {
                "Off".to_owned()
            } else if let Some(task) = &activity {
                clip(task, 48)
            } else {
                "Idle".to_owned()
            };
            let mut card = v_flex()
                .id(("team-bot", ix))
                .p_2()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(if is_working {
                    accent.opacity(0.7)
                } else {
                    c::border()
                })
                .bg(c::bg())
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .relative()
                                .child(avatar(bot_initials(&bot.name), accent, 30.))
                                .child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .right_0()
                                        .size(px(9.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(c::bg())
                                        .bg(if is_working {
                                            c::green()
                                        } else if bot.enabled {
                                            c::text_placeholder()
                                        } else {
                                            c::red()
                                        }),
                                ),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .truncate()
                                        .child(bot.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c::text_muted())
                                        .truncate()
                                        .child(if bot.role.trim().is_empty() {
                                            bot.provider.label().to_owned()
                                        } else {
                                            bot.role.clone()
                                        }),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if is_working {
                            c::green()
                        } else {
                            c::text_muted()
                        })
                        .child(status),
                );
            if let Some(m) = last_said {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(c::text_muted())
                        .italic()
                        .child(format!(
                            "{}“{}” · {}",
                            if m.kind == "decision" { "Decided " } else { "" },
                            clip(&m.text, 70),
                            relative_time(m.ts)
                        )),
                );
            }
            card = card.child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new(("team-mention", ix))
                            .ghost()
                            .xsmall()
                            .label("@ Mention")
                            .disabled(!bot.enabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.insert_mention(mention_name.clone(), window, cx);
                            })),
                    )
                    .child(
                        Button::new(("team-chat", ix))
                            .ghost()
                            .xsmall()
                            .label("1:1 chat")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_bot_chat(chat_bot.clone(), cx);
                            })),
                    ),
            );
            rail = rail.child(card);
        }
        rail.into_any_element()
    }

    /// Small "Board" chip linking a message to its task.
    fn card_chip(&self, ix: usize, title: String, cx: &mut Context<Self>) -> Button {
        Button::new(("team-msg-card", ix))
            .ghost()
            .xsmall()
            .icon(IconName::LayoutDashboard)
            .label(clip(&title, 40))
            .on_click(cx.listener(|this, _, _, cx| this.show_view(ViewKind::Kanban, cx)))
    }

    fn author_accent(&self, bots: &[BotProfile], msg: &TeamMessage) -> Hsla {
        match bots.iter().find(|b| b.id == msg.author_id) {
            Some(bot) => bot_color(&bot.color),
            None if msg.author_id == "user" => c::accent(),
            None => c::yellow(),
        }
    }

    /// A chat message; `continued` drops the avatar/name header when it
    /// follows the same author's message.
    fn chat_row(
        &self,
        ix: usize,
        msg: &TeamMessage,
        bots: &[BotProfile],
        continued: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let accent = self.author_accent(bots, msg);
        let author_bot = bots.iter().find(|b| b.id == msg.author_id);
        let body = div().text_sm().text_color(c::text()).child(
            TextView::markdown(("team-md", ix), emphasize_mentions(&msg.text, bots))
                .style(markdown_style(cx))
                .selectable(true),
        );
        let mut content = v_flex().flex_1().min_w_0();
        if !continued {
            let mut meta = h_flex()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(if author_bot.is_some() {
                            accent
                        } else {
                            c::text()
                        })
                        .child(msg.author_name.clone()),
                );
            if let Some(bot) = author_bot.filter(|b| !b.role.trim().is_empty()) {
                meta = meta.child(
                    div()
                        .text_xs()
                        .text_color(c::text_muted())
                        .child(bot.role.clone()),
                );
            }
            meta = meta.child(
                div()
                    .text_xs()
                    .text_color(c::text_placeholder())
                    .child(clock(msg.ts)),
            );
            if msg.card_id.is_some() {
                let title = msg.card_title.clone().unwrap_or_else(|| "task".to_owned());
                meta = meta.child(self.card_chip(ix, title, cx));
            }
            content = content.child(meta);
        }
        content = content.child(body);
        h_flex()
            .id(("team-chat-row", ix))
            .items_start()
            .gap_3()
            .px_4()
            .pt(px(if continued { 1. } else { 10. }))
            .pb(px(1.))
            .hover(|s| s.bg(c::surface()))
            .child(if continued {
                div().w(px(34.)).flex_none()
            } else {
                avatar(bot_initials(&msg.author_name), accent, 34.)
            })
            .child(content)
            .into_any_element()
    }

    /// A decision: highlighted card so choices are easy to find later.
    fn decision_row(
        &self,
        ix: usize,
        msg: &TeamMessage,
        bots: &[BotProfile],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let accent = self.author_accent(bots, msg);
        let mut header = h_flex()
            .gap_2()
            .items_center()
            .child(Icon::new(IconName::CircleCheck).small().text_color(accent))
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .font_family(MONO)
                    .text_color(accent)
                    .child("DECISION"),
            )
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(c::text())
                    .child(msg.author_name.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(c::text_placeholder())
                    .child(clock(msg.ts)),
            );
        if msg.card_id.is_some() {
            let title = msg.card_title.clone().unwrap_or_else(|| "task".to_owned());
            header = header.child(self.card_chip(ix, title, cx));
        }
        div()
            .px_4()
            .py_1p5()
            .child(
                h_flex()
                    .items_stretch()
                    .rounded_md()
                    .overflow_hidden()
                    .border_1()
                    .border_color(accent.opacity(0.45))
                    .bg(accent.opacity(0.07))
                    .child(div().w(px(3.)).flex_none().bg(accent))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .gap_1()
                            .child(header)
                            .child(
                                div().text_sm().text_color(c::text()).child(
                                    TextView::markdown(
                                        ("team-md", ix),
                                        emphasize_mentions(&msg.text, bots),
                                    )
                                    .style(markdown_style(cx))
                                    .selectable(true),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Runs, board moves, handoffs, notes and errors: one quiet line each.
    fn activity_row(&self, ix: usize, msg: &TeamMessage, cx: &mut Context<Self>) -> AnyElement {
        let (icon, color, verb) = activity_style(&msg.kind);
        let thread_ix = msg.session_id.as_ref().and_then(|sid| {
            self.threads
                .iter()
                .position(|t| t.session.as_deref() == Some(sid.as_str()))
        });
        let mut row = h_flex()
            .id(("team-activity", ix))
            .gap_2()
            .px_4()
            .py(px(3.))
            .items_center()
            .hover(|s| s.bg(c::surface()))
            .child(
                div()
                    .w(px(34.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(Icon::new(icon).xsmall().text_color(color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(if msg.kind == "error" {
                        c::red()
                    } else {
                        c::text_muted()
                    })
                    .child(format!(
                        "{} · {verb} · {}",
                        msg.author_name,
                        clip(&msg.text, ACTIVITY_CHARS)
                    )),
            );
        if msg.card_id.is_some() {
            let title = msg.card_title.clone().unwrap_or_else(|| "task".to_owned());
            row = row.child(self.card_chip(ix, title, cx));
        }
        if let Some(tix) = thread_ix {
            row = row.child(
                Button::new(("team-msg-chat", ix))
                    .ghost()
                    .xsmall()
                    .label("Open")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(tix, cx);
                        this.show_view(ViewKind::Chat, cx);
                    })),
            );
        }
        row.child(
            div()
                .flex_none()
                .text_xs()
                .text_color(c::text_placeholder())
                .child(clock(msg.ts)),
        )
        .into_any_element()
    }

    fn day_divider(label: String) -> AnyElement {
        h_flex()
            .px_4()
            .pt_3()
            .pb_1()
            .gap_3()
            .items_center()
            .child(div().flex_1().h(px(1.)).bg(c::border()))
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(c::text_muted())
                    .child(label),
            )
            .child(div().flex_1().h(px(1.)).bg(c::border()))
            .into_any_element()
    }

    fn team_empty_state(&self, room_name: &str, bots: &[BotProfile]) -> AnyElement {
        let example = bots
            .iter()
            .find(|b| b.enabled)
            .map(|b| b.name.clone())
            .unwrap_or_else(|| "YourBot".into());
        v_flex()
            .m_4()
            .p_4()
            .gap_2()
            .rounded_md()
            .bg(c::surface())
            .border_1()
            .border_color(c::border())
            .child(
                div()
                    .text_base()
                    .font_semibold()
                    .text_color(c::text())
                    .child(format!("Welcome to #{room_name}")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(c::text_muted())
                    .child("Your bots talk here. They post a decision when they pick up work, ask each other when a teammate's role fits, and answer when you @mention them — replies land right in this room. Runs, board moves and handoffs show up as activity lines."),
            )
            .child(
                v_flex()
                    .gap_1()
                    .pt_1()
                    .text_xs()
                    .font_family(MONO)
                    .text_color(c::accent())
                    .child(format!("@{example} what should we tackle first on the board?"))
                    .child(format!("@{example} plan the next task and agree on it with the team")),
            )
            .into_any_element()
    }

    /// Full Team Room panel (`ViewKind::Team`).
    pub(crate) fn team_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let bots = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default();
        let messages = self
            .team_view_data
            .as_ref()
            .map(|v| v.messages.clone())
            .unwrap_or_default();
        let replying: Vec<BotProfile> = self
            .team_view_data
            .as_ref()
            .map(|v| {
                bots.iter()
                    .filter(|b| v.replying.contains(&b.id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let warning = self.team_view_data.as_ref().and_then(|v| v.warning.clone());
        let working = bots.iter().filter(|b| self.bot_presence(&b.id).0).count();
        let scheduled = self
            .automation_view
            .as_ref()
            .map(|v| {
                v.snapshot
                    .jobs
                    .iter()
                    .filter(|j| j.status == "scheduled" || j.status == "running")
                    .count()
            })
            .unwrap_or(0);
        let decisions = messages.iter().filter(|m| m.kind == "decision").count();
        let room_name = folder_name(&self.workspace_path());

        let header = h_flex()
            .h(px(44.))
            .flex_none()
            .px_4()
            .gap_2()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .items_center()
            .child(Icon::new(IconName::User).small().text_color(c::accent()))
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(c::text())
                    .child("Team Room"),
            )
            .child(
                div()
                    .text_xs()
                    .font_family(MONO)
                    .text_color(c::text_muted())
                    .child(format!("#{room_name}")),
            )
            .child(
                h_flex()
                    .px_2()
                    .py_0p5()
                    .gap_1()
                    .rounded_full()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .items_center()
                    .child(div().size(px(6.)).rounded_full().bg(if working > 0 {
                        c::green()
                    } else {
                        c::text_placeholder()
                    }))
                    .child(div().text_xs().text_color(c::text_muted()).child(format!(
                        "{working} active · {scheduled} scheduled · {decisions} decisions"
                    ))),
            )
            .child(div().flex_1())
            .child(
                Button::new("team-goto-board")
                    .ghost()
                    .xsmall()
                    .icon(IconName::LayoutDashboard)
                    .label("Board")
                    .on_click(cx.listener(|this, _, _, cx| this.show_view(ViewKind::Kanban, cx))),
            )
            .child(
                Button::new("team-goto-auto")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Settings2)
                    .label("Automations")
                    .on_click(
                        cx.listener(|this, _, _, cx| this.show_view(ViewKind::Automations, cx)),
                    ),
            )
            .child(
                Button::new("team-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .disabled(self.team_loading)
                    .on_click(cx.listener(|this, _, _, cx| this.open_team(cx))),
            )
            .child(
                Button::new("team-clear")
                    .ghost()
                    .xsmall()
                    .label(if self.team_confirm_clear {
                        "Confirm clear"
                    } else {
                        "Clear"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.clear_team_room(cx))),
            );

        let filters = h_flex()
            .flex_none()
            .px_3()
            .py_1p5()
            .gap_1()
            .flex_wrap()
            .border_b_1()
            .border_color(c::border())
            .children(TeamFilter::ALL.into_iter().enumerate().map(|(ix, f)| {
                let count = messages.iter().filter(|m| f.matches(&m.kind)).count();
                let btn = Button::new(("team-filter", ix))
                    .xsmall()
                    .label(format!("{} {count}", f.label()));
                let btn = if self.team_filter == f {
                    btn.primary()
                } else {
                    btn.ghost()
                };
                btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.team_filter = f;
                    this.team_scroll.scroll_to_bottom();
                    cx.notify();
                }))
            }));

        let mut feed = v_flex()
            .id("team-scroll")
            .track_scroll(&self.team_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_3();
        if let Some(warn) = warning {
            feed = feed.child(
                div()
                    .m_3()
                    .p_2p5()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::yellow())
                    .text_xs()
                    .text_color(c::yellow())
                    .child(warn),
            );
        }
        let filtered: Vec<(usize, &TeamMessage)> = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| self.team_filter.matches(&m.kind))
            .collect();
        if messages.is_empty() {
            feed = feed.child(self.team_empty_state(&room_name, &bots));
        } else if filtered.is_empty() {
            feed = feed.child(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(c::text_muted())
                    .child("Nothing under this filter yet."),
            );
        }
        let mut prev: Option<&TeamMessage> = None;
        let mut prev_day = None;
        for (ix, msg) in filtered {
            let day = local_date(msg.ts);
            if day != prev_day {
                if let Some(d) = day {
                    feed = feed.child(Self::day_divider(day_label(d)));
                }
                prev_day = day;
                prev = None;
            }
            let row = match msg.kind.as_str() {
                "chat" => {
                    let continued = prev.is_some_and(|p| {
                        p.kind == "chat"
                            && p.author_id == msg.author_id
                            && msg.ts.saturating_sub(p.ts) <= GROUP_WINDOW
                            && msg.card_id.is_none()
                    });
                    self.chat_row(ix, msg, &bots, continued, cx)
                }
                "decision" => self.decision_row(ix, msg, &bots, cx),
                _ => self.activity_row(ix, msg, cx),
            };
            feed = feed.child(row);
            prev = Some(msg);
        }
        for bot in &replying {
            feed = feed.child(
                h_flex()
                    .px_4()
                    .pt_2()
                    .gap_3()
                    .items_center()
                    .child(avatar(
                        bot_initials(&bot.name),
                        bot_color(&bot.color).opacity(0.6),
                        34.,
                    ))
                    .child(
                        div()
                            .text_sm()
                            .italic()
                            .text_color(c::text_muted())
                            .child(format!("{} is replying…", bot.name)),
                    ),
            );
        }

        let mut composer = v_flex()
            .flex_none()
            .px_3()
            .pt_2()
            .pb_3()
            .gap_2()
            .border_t_1()
            .border_color(c::border())
            .bg(c::surface());
        if let Some((msg, is_err)) = self.team_notice.clone() {
            let tone = if is_err { c::red() } else { c::green() };
            composer = composer.child(
                h_flex()
                    .px_2p5()
                    .py_1()
                    .gap_2()
                    .rounded_md()
                    .bg(c::bg())
                    .border_1()
                    .border_color(tone)
                    .items_center()
                    .child(div().flex_1().text_xs().text_color(tone).child(msg))
                    .child(
                        Button::new("team-notice-dismiss")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.team_notice = None;
                                this.team_confirm_clear = false;
                                cx.notify();
                            })),
                    ),
            );
        }
        composer = composer
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .children(
                        bots.iter()
                            .filter(|b| b.enabled)
                            .enumerate()
                            .map(|(ix, bot)| {
                                let name = bot.name.clone();
                                Button::new(("team-composer-mention", ix))
                                    .ghost()
                                    .xsmall()
                                    .label(format!("@{}", bot.name))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.insert_mention(name.clone(), window, cx);
                                    }))
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Textarea::new(&self.team_input).appearance(true)),
                    )
                    .child(
                        Button::new("team-send")
                            .primary()
                            .small()
                            .label("Send")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.send_team_message(window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(c::text_placeholder())
                    .child("Enter sends · Shift+Enter for a new line · @mention bots to get their reply here (up to three per message)"),
            );

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.team_presence_rail(&bots, &messages, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(filters)
                            .child(feed)
                            .child(composer),
                    ),
            )
            .into_any_element()
    }
}
