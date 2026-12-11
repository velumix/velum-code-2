//! Team Room (`ViewKind::Team`): the War Room + bot group chat.
//!
//! One live place to watch every bot work together — scheduled runs,
//! Kanban moves, handoffs and delegations are mirrored here as messages,
//! bots can post progress and ask each other questions (`say`/`ask`
//! velum-actions), and the user talks to the whole room or @mentions a
//! bot to put it to work. Presence is derived from live threads and
//! automation runs, so the rail always shows who is actually working.
use gpui::*;
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use super::bots::bot_initials;
use crate::backend::{self, BotProfile, TeamRequest};
use crate::panels::{bot_color, folder_name};
use crate::workspace::relative_time;
use crate::{palette as c, ViewKind, Workspace, MONO};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeamFilter {
    All,
    Chat,
    Runs,
    Handoffs,
    Board,
    Errors,
}

impl TeamFilter {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Chat,
        Self::Runs,
        Self::Handoffs,
        Self::Board,
        Self::Errors,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Chat => "Chat",
            Self::Runs => "Runs",
            Self::Handoffs => "Handoffs",
            Self::Board => "Board",
            Self::Errors => "Errors",
        }
    }

    fn matches(self, kind: &str) -> bool {
        match self {
            Self::All => true,
            Self::Chat => kind == "chat" || kind == "system",
            Self::Runs => kind == "run",
            Self::Handoffs => kind == "handoff" || kind == "delegate",
            Self::Board => kind == "board",
            Self::Errors => kind == "error",
        }
    }
}

/// Accent color + short label for a room message kind.
fn kind_style(kind: &str) -> (Hsla, &'static str) {
    match kind {
        "run" => (c::accent(), "RUN"),
        "handoff" => (c::purple(), "HANDOFF"),
        "delegate" => (c::purple(), "DELEGATED"),
        "board" => (c::green(), "BOARD"),
        "error" => (c::red(), "ERROR"),
        "system" => (c::yellow(), "SYSTEM"),
        _ => (c::text_muted(), "CHAT"),
    }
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
                    Ok(view) => {
                        if this.view == ViewKind::Team {
                            this.team_seen_ts =
                                view.messages.iter().map(|m| m.ts).max().unwrap_or(0);
                        }
                        this.team_view_data = Some(view);
                    }
                    Err(err) => {
                        this.team_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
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

    /// Live presence for one bot: (working, current activity).
    fn bot_presence(&self, bot_id: &str) -> (bool, Option<String>) {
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
                    Ok(view) => {
                        this.team_seen_ts = view.messages.iter().map(|m| m.ts).max().unwrap_or(0);
                        this.team_view_data = Some(view);
                    }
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
                "Clear this room's history? Click Clear again to confirm. Board tasks and runs are not affected.".into(),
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

    /// Puts one mentioned bot to work on the room message, reusing its
    /// existing thread when it has one. The bot's reply lands both in its
    /// thread and (via its `say` action) back in this room.
    fn dispatch_to_bot(
        &mut self,
        bot: BotProfile,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.bot_id.as_deref() == Some(bot.id.as_str()) && t.session.is_some())
        {
            if self.threads[ix].running {
                self.team_notice = Some((
                    format!(
                        "{} is already working — your message is in the room for it to see next turn.",
                        bot.name
                    ),
                    false,
                ));
                cx.notify();
                return;
            }
            self.select(ix, cx);
        } else {
            self.pending_bot = Some(bot.clone());
            self.new_thread(cx);
            if self
                .threads
                .get(self.active)
                .is_none_or(|t| t.session.is_none())
            {
                self.team_notice =
                    Some((format!("Couldn't start a session for {}.", bot.name), true));
                cx.notify();
                return;
            }
        }
        let prompt = format!(
            "[Team Room] {text}\n\nYou are speaking in the shared Team Room: answer the user, do the work if asked, and include a `say` action with your reply for the room (plus board actions when a task changes)."
        );
        self.composer
            .update(cx, |s, cx| s.set_value(prompt, window, cx));
        self.send(window, cx);
    }

    /// Composer submit: post to the room, then wake every @mentioned bot
    /// (capped at three so one message can never stampede the roster).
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
        let workspace = self.workspace_path();
        self.run_team_mutation(
            TeamRequest::Post {
                workspace,
                author_id: "user".into(),
                author_name: "You".into(),
                text: text.clone(),
                mentions: mentioned.iter().map(|b| b.id.clone()).collect(),
            },
            cx,
        );
        if mentioned.is_empty() {
            self.team_notice = None;
        } else {
            let names = mentioned
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            self.team_notice = Some((
                format!("Asked {names} — replies will appear here and in their chats."),
                false,
            ));
        }
        for bot in mentioned {
            self.dispatch_to_bot(bot, &text, window, cx);
        }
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

    /// Left rail: who is on the team and what each bot is doing right now.
    fn team_presence_rail(&self, bots: &[BotProfile], cx: &mut Context<Self>) -> AnyElement {
        let working = bots.iter().filter(|b| self.bot_presence(&b.id).0).count();
        let mut rail = v_flex()
            .id("team-presence-scroll")
            .w(px(232.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(c::border())
            .bg(c::surface())
            .p_2()
            .gap_1p5()
            .child(
                h_flex()
                    .px_1()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text())
                            .child("TEAM"),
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
                                format!("{working} working")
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
                            .child("No bots yet. Create specialists in Bots Studio and they will show up here, ready to @mention."),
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
            let status = if !bot.enabled {
                "Off"
            } else if is_working {
                "Working"
            } else {
                "Idle"
            };
            rail = rail.child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(if is_working { accent } else { c::border() })
                    .bg(c::bg())
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .size(px(28.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(accent)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::bg())
                                    .child(bot_initials(&bot.name)),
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
                                            .child(bot.name.clone()),
                                    )
                                    .child(div().text_xs().text_color(c::text_muted()).child(
                                        if bot.role.trim().is_empty() {
                                            bot.provider.label().to_owned()
                                        } else {
                                            bot.role.clone()
                                        },
                                    )),
                            )
                            .child(div().size(px(7.)).flex_none().rounded_full().bg(
                                if is_working {
                                    c::green()
                                } else if bot.enabled {
                                    c::text_placeholder()
                                } else {
                                    c::red()
                                },
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if is_working {
                                c::green()
                            } else {
                                c::text_muted()
                            })
                            .child(match &activity {
                                Some(task) => format!("{status} · {task}"),
                                None => status.to_owned(),
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new(("team-mention", ix))
                                    .ghost()
                                    .xsmall()
                                    .label("Mention")
                                    .disabled(!bot.enabled)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.insert_mention(mention_name.clone(), window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("team-chat", ix))
                                    .ghost()
                                    .xsmall()
                                    .label("Chat")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_bot_chat(chat_bot.clone(), cx);
                                    })),
                            ),
                    ),
            );
        }
        rail.into_any_element()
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
        let warning = self.team_view_data.as_ref().and_then(|v| v.warning.clone());
        let filtered: Vec<_> = messages
            .iter()
            .filter(|m| self.team_filter.matches(&m.kind))
            .collect();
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
                    .child(
                        div()
                            .text_xs()
                            .text_color(c::text_muted())
                            .child(format!("{working} working · {scheduled} scheduled")),
                    ),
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
                    .label(if self.team_loading {
                        "Loading…"
                    } else {
                        "Refresh"
                    })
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
            .py_2()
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
                    cx.notify();
                }))
            }));

        let mut feed = v_flex()
            .id("team-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_2();
        if let Some((msg, is_err)) = self.team_notice.clone() {
            feed = feed.child(
                h_flex()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if is_err { c::red() } else { c::green() })
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(if is_err { c::red() } else { c::green() })
                            .child(msg),
                    )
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
        if let Some(warn) = warning {
            feed = feed.child(
                div()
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
        if messages.is_empty() {
            feed = feed.child(
                v_flex()
                    .p_4()
                    .gap_2()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(c::text())
                            .child(format!("Welcome to #{room_name}")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(c::text_muted())
                            .child("This is your team's shared room. Scheduled runs, board moves, handoffs and delegations appear here automatically. Bots can post progress and ask each other questions — and you can @mention any bot below to put it to work."),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(MONO)
                            .text_color(c::accent())
                            .child("Try: @YourBot review the open board tasks and report back here"),
                    ),
            );
        } else if filtered.is_empty() {
            feed = feed.child(
                div()
                    .p_3()
                    .text_sm()
                    .text_color(c::text_muted())
                    .child("Nothing under this filter yet."),
            );
        }
        for (ix, msg) in filtered.iter().enumerate() {
            let author_bot = bots.iter().find(|b| b.id == msg.author_id);
            let accent = match author_bot {
                Some(bot) => bot_color(&bot.color),
                None if msg.author_id == "user" => c::accent(),
                None => c::yellow(),
            };
            let (kind_color, kind_label) = kind_style(&msg.kind);
            let thread_ix = msg.session_id.as_ref().and_then(|sid| {
                self.threads
                    .iter()
                    .position(|t| t.session.as_deref() == Some(sid.as_str()))
            });
            let mut meta = h_flex().gap_1p5().items_center().flex_wrap().child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(c::text())
                    .child(msg.author_name.clone()),
            );
            if msg.kind != "chat" {
                meta = meta.child(
                    div()
                        .px_1p5()
                        .rounded_full()
                        .border_1()
                        .border_color(kind_color)
                        .text_xs()
                        .font_family(MONO)
                        .text_color(kind_color)
                        .child(kind_label),
                );
            }
            meta = meta.child(
                div()
                    .text_xs()
                    .text_color(c::text_muted())
                    .child(relative_time(msg.ts)),
            );
            if msg.card_id.is_some() {
                let title = msg.card_title.clone().unwrap_or_else(|| "task".to_owned());
                meta = meta.child(
                    Button::new(("team-msg-card", ix))
                        .ghost()
                        .xsmall()
                        .icon(IconName::LayoutDashboard)
                        .label(title)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.show_view(ViewKind::Kanban, cx)),
                        ),
                );
            }
            if let Some(tix) = thread_ix {
                meta = meta.child(
                    Button::new(("team-msg-chat", ix))
                        .ghost()
                        .xsmall()
                        .label("Open chat")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select(tix, cx);
                            this.show_view(ViewKind::Chat, cx);
                        })),
                );
            }
            feed = feed.child(
                h_flex()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .size(px(28.))
                            .flex_none()
                            .rounded_full()
                            .bg(accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::bg())
                            .child(bot_initials(&msg.author_name)),
                    )
                    .child(
                        v_flex().flex_1().min_w_0().gap_0p5().child(meta).child(
                            div()
                                .text_sm()
                                .text_color(c::text())
                                .child(msg.text.clone()),
                        ),
                    ),
            );
        }

        let composer = v_flex()
            .flex_none()
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(c::border())
            .bg(c::surface())
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(c::text_muted())
                            .child("Mention:"),
                    )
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
                    .text_color(c::text_muted())
                    .child("Enter sends · Shift+Enter for a new line · @mentioning a bot starts it working in its own chat; its reply posts back here."),
            );

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.team_presence_rail(&bots, cx))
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
