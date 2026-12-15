//! Docked Velum Agent UI: thread toolbar, Provider/Model/Reasoning popovers,
//! tool approval cards, composer, and agent panel assembly.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use gpui_kit_assets::IconName as KitIcon;

use crate::backend::{QueueRequest, Request};
use crate::explorer;
use crate::hud::{HudChamfer as _, HudMaterial};
use crate::motion;
use crate::palette as c;
use crate::panels::bot_color;
use crate::sample::Entry;
use crate::status_monitor::{format_duration_compact, format_elapsed_live, ModelPhase};
use crate::ui::UiStyled as _;
use crate::workspace::bots::bot_initials;
use crate::workspace::{
    dot, format_tokens, icon_button, menu_note, pulse_dot, reasoning_description, reasoning_label,
    relative_time, request_button, spinner,
};
use crate::{ExtensionsTab, SidebarMode, ViewKind, Workspace, CONTENT_WIDTH, MONO};

pub(crate) fn phase_color(phase: ModelPhase) -> Hsla {
    match phase {
        ModelPhase::Idle => c::text_subtle(),
        ModelPhase::Connecting | ModelPhase::RunningTools => c::accent(),
        ModelPhase::Thinking => c::purple(),
        ModelPhase::Responding | ModelPhase::Completed => c::green(),
        ModelPhase::Retrying
        | ModelPhase::WaitingApproval
        | ModelPhase::WaitingQuestion
        | ModelPhase::Cancelled => c::yellow(),
        ModelPhase::Failed => c::red(),
    }
}

pub(crate) fn phase_indicator(id: impl Into<ElementId>, phase: ModelPhase) -> AnyElement {
    let color = phase_color(phase);
    match phase {
        ModelPhase::Responding | ModelPhase::WaitingApproval | ModelPhase::WaitingQuestion => {
            pulse_dot(id, color).into_any_element()
        }
        ModelPhase::Completed => Icon::new(IconName::CircleCheck)
            .xsmall()
            .text_color(color)
            .into_any_element(),
        ModelPhase::Cancelled => Icon::new(IconName::Square)
            .xsmall()
            .text_color(color)
            .into_any_element(),
        ModelPhase::Failed => Icon::new(IconName::CircleX)
            .xsmall()
            .text_color(color)
            .into_any_element(),
        _ => spinner(id, color).into_any_element(),
    }
}

/// Slash commands offered by the composer popup.
const SLASH_COMMANDS: [(&str, &str); 13] = [
    ("/beads", "Toggle inline Beads queue, memory & molecules"),
    ("/bead", "Create & pin a new bead (/bead <title>)"),
    ("/next", "Claim & work on the next ready bead"),
    ("/done", "Close the active pinned bead (/done [summary])"),
    (
        "/remember",
        "Save a durable Beads memory (/remember key: fact)",
    ),
    ("/new", "Start a new agent thread"),
    ("/diff", "Open Source Control & Git Diff"),
    ("/terminal", "Toggle docked terminal"),
    ("/search", "Open workspace search"),
    ("/colab", "Open Built-in Google Colab Hub"),
    ("/kernel", "Select Notebook Kernel (Google Colab / Jupyter)"),
    ("/stop", "Stop the active agent turn"),
    ("/checkpoint", "Restore the latest agent checkpoint"),
];

fn slash_needs_arg(cmd: &str) -> bool {
    matches!(cmd, "/bead" | "/remember")
}

fn slash_matches(input: &str) -> Vec<(&'static str, &'static str)> {
    let needle = input.trim_start().to_ascii_lowercase();
    SLASH_COMMANDS
        .into_iter()
        .filter(|(cmd, _)| cmd.starts_with(&needle))
        .collect()
}

/// The `@query` at the end of the composer text, when the file popup applies.
fn at_query(raw: &str) -> Option<&str> {
    let last = raw.split_whitespace().last()?;
    let query = last.strip_prefix('@')?;
    raw.ends_with(last).then_some(query)
}

/// Footer under a composer popup, teaching its keyboard controls.
fn suggestion_hint() -> impl IntoElement {
    h_flex()
        .px_2()
        .pt_1()
        .pb_0p5()
        .gap_2()
        .text_caption()
        .text_color(c::text_subtle())
        .child("↑↓ move")
        .child("Enter select")
        .child("Esc dismiss")
}

impl Workspace {
    pub(crate) fn agent_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.threads.get(self.active);
        let title = thread
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "New thread".into());
        let running = thread.is_some_and(|t| t.running);
        let running_phase = thread.filter(|t| t.running).map(|t| t.monitor.phase);
        let queued = thread.map_or(0, |t| t.queue.items.len());
        let queue_paused = thread.is_some_and(|t| t.queue.paused);
        let active_bot_badge: Option<(Option<String>, String, Hsla)> = thread.and_then(|t| {
            if t.bot.is_empty() {
                return None;
            }
            let color = t
                .bot_id
                .as_deref()
                .and_then(|id| {
                    self.bots_view
                        .as_ref()?
                        .profiles
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| bot_color(&p.color))
                })
                .unwrap_or_else(c::accent);
            Some((t.bot_id.clone(), t.bot.to_string(), color))
        });

        // Only surface an alert chip in the header when actionable (high context or rate limit).
        let alert_badge: Option<(String, Hsla)> = thread.and_then(|t| {
            if let Some((w, u)) = t
                .rate_limits
                .iter()
                .filter_map(|w| w.utilization.map(|u| (w, u)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .filter(|(_, u)| *u >= 0.80)
            {
                let pct = (u * 100.0).round() as u64;
                let color = if u >= 0.95 { c::red() } else { c::yellow() };
                let name = if w.name.is_empty() {
                    "Limit"
                } else {
                    w.name.as_str()
                };
                return Some((format!("{name} {pct}%"), color));
            }
            let used = t.context_used?;
            let win = t.context_window.filter(|w| *w > 0)?;
            let pct = (used as f64 / win as f64) * 100.0;
            if pct >= 75.0 {
                let color = if pct >= 90.0 { c::red() } else { c::yellow() };
                return Some((format!("{}%", pct.round() as u64), color));
            }
            None
        });

        let chats_sidebar_open = self.sidebar_open && self.sidebar_mode == SidebarMode::Threads;
        let is_full_chat = self.view == ViewKind::Chat;
        let open_count = self.threads.len();

        let toolbar_frame_btn =
            |id: &'static str, icon: IconName, active: bool, tip: &'static str| {
                let accent = c::accent();
                div()
                    .id(id)
                    .w(px(28.))
                    .h(px(26.))
                    .chamfer_badge()
                    .border_1()
                    .border_color(if active {
                        accent.opacity(0.65)
                    } else {
                        c::border_strong()
                    })
                    .bg(if active {
                        HudMaterial::badge(c::element_selected(), accent, 0.65)
                    } else {
                        HudMaterial::badge(c::surface(), accent, 0.12)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(if active { accent } else { c::text_muted() })
                    .hover(move |s| {
                        s.bg(HudMaterial::badge(c::element_hover(), accent, 0.50))
                            .border_color(accent)
                            .text_color(c::text())
                    })
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                    })
                    .child(Icon::new(icon).xsmall())
            };

        h_flex()
            .h(px(44.))
            .px_3p5()
            .gap_2()
            .items_center()
            .flex_none()
            .bg(HudMaterial::chrome_bar(
                c::surface(),
                c::accent(),
                false,
                0.22,
            ))
            .border_b_1()
            .border_color(c::border())
            // Left: Hermes-style framed active chat title pill (click switches chats, right-click or menu renames)
            .child(if self.chat_title_editing {
                h_flex()
                    .w(px(260.))
                    .h(px(28.))
                    .px_2()
                    .gap_1()
                    .items_center()
                    .rounded(px(7.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::accent())
                    .child(
                        div().flex_1().min_w_0().child(
                            Textarea::new(&self.chat_title_input)
                                .appearance(false)
                                .bordered(false),
                        ),
                    )
                    .child(
                        div()
                            .id("chat-title-save")
                            .p_0p5()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_color(c::green())
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit_chat_title(window, cx);
                            }))
                            .child(Icon::new(IconName::Check).xsmall()),
                    )
                    .child(
                        div()
                            .id("chat-title-cancel")
                            .p_0p5()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_color(c::text_subtle())
                            .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_chat_title_edit(window, cx);
                            }))
                            .child(Icon::new(IconName::Close).xsmall()),
                    )
                    .into_any_element()
            } else {
                h_flex()
                    .id("agent-thread-picker")
                    .max_w(px(320.))
                    .min_w_0()
                    .h(px(28.))
                    .px_2p5()
                    .gap_1p5()
                    .items_center()
                    .overflow_hidden()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if self.thread_picker_open {
                        c::accent().opacity(0.65)
                    } else {
                        c::border()
                    })
                    .bg(if self.thread_picker_open {
                        c::element_selected()
                    } else {
                        c::surface()
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()).border_color(c::border_strong()))
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Switch chat (Right-click to rename)")
                            .build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.begin_chat_title_edit(window, cx);
                        }),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        let opening = !this.thread_picker_open;
                        this.thread_picker_open = opening;
                        this.more_menu = false;
                        this.model_menu = false;
                        this.skills_menu = false;
                        this.beads_hub.chat_drawer_open = false;
                        if opening {
                            if this.bots_view.is_none() {
                                this.load_bots(cx);
                            }
                            this.thread_search.update(cx, |s, cx| s.focus(window, cx));
                        }
                        cx.notify();
                    }))
                    .when(running, |row| {
                        let col = running_phase.map(phase_color).unwrap_or_else(c::accent);
                        row.child(spinner("toolbar-live-spin", col))
                    })
                    .when_some(running_phase, |row, phase| {
                        // Ely-style live status: the current phase, shimmering.
                        row.child(crate::motion::shimmer_label(
                            phase.short_label(),
                            phase_color(phase),
                        ))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_label()
                            .font_semibold()
                            .text_color(c::text())
                            .child(title),
                    )
                    .when(!chats_sidebar_open && open_count > 1, |row| {
                        row.child(
                            div()
                                .px_1()
                                .rounded(px(4.))
                                .bg(c::element())
                                .font_family(MONO)
                                .text_size(px(10.))
                                .text_color(c::text_subtle())
                                .child(open_count.to_string()),
                        )
                    })
                    .child(
                        Icon::new(if self.thread_picker_open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .xsmall()
                        .text_color(c::text_subtle()),
                    )
                    .into_any_element()
            })
            .when_some(active_bot_badge, |d, (bot_id, bot_name, color)| {
                d.child(
                    h_flex()
                        .id("toolbar-active-bot")
                        .px_2()
                        .py_0p5()
                        .gap_1()
                        .items_center()
                        .rounded_full()
                        .bg(color.opacity(0.12))
                        .border_1()
                        .border_color(color.opacity(0.38))
                        .cursor_pointer()
                        .hover(|s| s.bg(color.opacity(0.2)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.thread_picker_open = false;
                            this.more_menu = false;
                            this.open_view(ViewKind::Bots, cx);
                            if let Some(id) = bot_id.clone() {
                                this.select_bot_profile(id, window, cx);
                            }
                        }))
                        .child(div().size(px(6.)).rounded_full().bg(color))
                        .child(
                            div()
                                .max_w(px(110.))
                                .truncate()
                                .text_caption()
                                .font_medium()
                                .text_color(color)
                                .child(bot_name),
                        ),
                )
            })
            .when_some(alert_badge, |d, (label, color)| {
                d.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_full()
                        .bg(c::surface())
                        .border_1()
                        .border_color(color.opacity(0.45))
                        .font_family(MONO)
                        .text_caption()
                        .text_color(color)
                        .child(label),
                )
            })
            .when(queued > 0, |d| {
                d.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_full()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .font_family(MONO)
                        .text_caption()
                        .text_color(c::yellow())
                        .child(if queue_paused {
                            format!("+{queued}‖")
                        } else {
                            format!("+{queued}")
                        }),
                )
            })
            .child(div().flex_1().min_w_0())
            // Right: Hermes-style framed workspace & chat controls
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .child(
                        toolbar_frame_btn(
                            "toggle-chats-sidebar",
                            if chats_sidebar_open {
                                IconName::PanelLeftClose
                            } else {
                                IconName::PanelLeftOpen
                            },
                            chats_sidebar_open,
                            if chats_sidebar_open {
                                "Hide Chats sidebar"
                            } else {
                                "Show Chats sidebar"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.thread_picker_open = false;
                            this.more_menu = false;
                            if this.sidebar_open && this.sidebar_mode == SidebarMode::Threads {
                                this.sidebar_open = false;
                            } else {
                                this.sidebar_open = true;
                                this.sidebar_mode = SidebarMode::Threads;
                            }
                            this.save_shell_preferences();
                            cx.notify();
                        })),
                    )
                    .child(
                        toolbar_frame_btn(
                            "expand-agent",
                            if is_full_chat {
                                IconName::PanelRightOpen
                            } else {
                                IconName::Maximize
                            },
                            is_full_chat,
                            if is_full_chat {
                                "Split with Code Editor"
                            } else {
                                "Focus full Chat view"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.thread_picker_open = false;
                            this.more_menu = false;
                            if this.view == ViewKind::Chat {
                                this.view = ViewKind::Editor;
                                this.agent_dock_open = true;
                            } else {
                                this.view = ViewKind::Chat;
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        toolbar_frame_btn(
                            "agent-new-thread",
                            IconName::Plus,
                            false,
                            "New chat (Ctrl+N)",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_new_chat(window, cx);
                        })),
                    )
                    .child(
                        toolbar_frame_btn(
                            "more",
                            if self.more_menu {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            },
                            self.more_menu,
                            "Chat actions",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.more_menu = !this.more_menu;
                            this.thread_picker_open = false;
                            this.model_menu = false;
                            this.skills_menu = false;
                            cx.notify();
                        })),
                    ),
            )
    }

    /// Minimalist inline thread & history picker popover anchored beneath the agent header.
    pub(crate) fn thread_picker_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.thread_picker_open {
            return div().into_any_element();
        }
        let filter = self
            .thread_search
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let show_close = self.threads.len() > 1;
        let active_rows: Vec<AnyElement> = self
            .threads
            .iter()
            .enumerate()
            .filter_map(|(ix, t)| {
                if !filter.is_empty()
                    && !t.title.to_ascii_lowercase().contains(&filter)
                    && !t.bot.to_ascii_lowercase().contains(&filter)
                    && !t.provider.label().to_ascii_lowercase().contains(&filter)
                {
                    return None;
                }
                let active = ix == self.active;
                Some(
                    h_flex()
                        .id(("picker-thread", ix))
                        .px_2()
                        .py_1p5()
                        .gap_2()
                        .items_center()
                        .radius_control()
                        .cursor_pointer()
                        .when(active, |d| d.bg(c::element_selected()))
                        .when(!active, |d| d.hover(|s| s.bg(c::element_hover())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.thread_picker_open = false;
                            this.select(ix, cx);
                        }))
                        .child(if t.running {
                            spinner(("picker-spin", ix), phase_color(t.monitor.phase))
                                .into_any_element()
                        } else if active {
                            dot(c::accent()).into_any_element()
                        } else {
                            dot(c::border_strong()).into_any_element()
                        })
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .truncate()
                                        .text_label()
                                        .when(active, |d| d.font_medium())
                                        .text_color(if active {
                                            c::text()
                                        } else {
                                            c::text_muted()
                                        })
                                        .child(t.title.clone()),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .text_caption()
                                        .text_color(if t.running {
                                            phase_color(t.monitor.phase)
                                        } else {
                                            c::text_subtle()
                                        })
                                        .when(!t.bot.is_empty(), |r| {
                                            r.child(t.bot.clone()).child("·")
                                        })
                                        .child(t.provider.label())
                                        .child("·")
                                        .child(if t.running {
                                            t.monitor.compact_label().into()
                                        } else {
                                            t.when.clone()
                                        }),
                                ),
                        )
                        .when(show_close, |row| {
                            row.child(
                                div()
                                    .id(("picker-thread-close", ix))
                                    .p_0p5()
                                    .radius_control()
                                    .text_color(c::text_subtle())
                                    .hover(|s| s.bg(c::element()).text_color(c::text()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close_thread_at(ix, cx);
                                    }))
                                    .child(Icon::new(IconName::Close).xsmall()),
                            )
                        })
                        .into_any_element(),
                )
            })
            .collect();

        let open_tabs: std::collections::HashSet<&str> = self
            .threads
            .iter()
            .filter_map(|t| t.tab.as_deref())
            .collect();
        let history_limit = if filter.is_empty() { 12 } else { 25 };
        let history_rows: Vec<AnyElement> = self
            .history
            .iter()
            .filter(|saved| !open_tabs.contains(saved.tab.as_str()))
            .filter(|saved| {
                filter.is_empty()
                    || saved.title.to_ascii_lowercase().contains(&filter)
                    || saved.workspace.to_ascii_lowercase().contains(&filter)
            })
            .take(history_limit)
            .map(|saved| {
                let tab = saved.tab.clone();
                let forget_tab = saved.tab.clone();
                let folder = saved
                    .workspace
                    .trim_end_matches(['\\', '/'])
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                h_flex()
                    .id((ElementId::from("picker-history"), tab.clone()))
                    .px_2()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .radius_control()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.thread_picker_open = false;
                        this.resume(tab.clone(), cx);
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .truncate()
                                    .text_label()
                                    .text_color(c::text_muted())
                                    .child(saved.title.clone()),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(folder)
                                    .child("·")
                                    .child(relative_time(saved.modified)),
                            ),
                    )
                    .child(
                        div()
                            .id((ElementId::from("picker-history-forget"), forget_tab.clone()))
                            .p_0p5()
                            .radius_control()
                            .text_color(c::text_subtle())
                            .hover(|s| s.bg(c::element()).text_color(c::red()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.forget_history(forget_tab.clone(), cx);
                            }))
                            .child(Icon::new(IconName::Close).xsmall()),
                    )
                    .into_any_element()
            })
            .collect();

        let bot_rows: Vec<AnyElement> = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.as_slice())
            .unwrap_or(&[])
            .iter()
            .filter(|b| b.enabled)
            .filter(|b| {
                filter.is_empty()
                    || b.name.to_ascii_lowercase().contains(&filter)
                    || b.role.to_ascii_lowercase().contains(&filter)
                    || b.provider.label().to_ascii_lowercase().contains(&filter)
            })
            .take(8)
            .enumerate()
            .map(|(ix, bot)| {
                let bid = bot.id.clone();
                let accent = bot_color(&bot.color);
                let initials = bot_initials(&bot.name);
                let sub = if !bot.role.is_empty() {
                    bot.role.clone()
                } else {
                    bot.provider.label().to_owned()
                };
                h_flex()
                    .id(("picker-bot", ix))
                    .px_2()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .radius_control()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.thread_picker_open = false;
                        this.start_chat_with_bot(bid.clone(), cx);
                        this.composer.update(cx, |s, cx| s.focus(window, cx));
                    }))
                    .child(
                        div()
                            .size(px(20.))
                            .flex_none()
                            .rounded_full()
                            .bg(accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_caption()
                            .font_semibold()
                            .text_color(c::bg())
                            .child(initials),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .truncate()
                                    .text_label()
                                    .text_color(c::text())
                                    .child(bot.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(sub),
                            ),
                    )
                    .child(
                        Icon::new(IconName::ArrowRight)
                            .xsmall()
                            .text_color(c::text_subtle()),
                    )
                    .into_any_element()
            })
            .collect();

        let no_matches = active_rows.is_empty() && history_rows.is_empty() && bot_rows.is_empty();

        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pt_1p5()
            .pb_1()
            .flex()
            .justify_center()
            .child(motion::dropdown_drop(
                "thread-picker-drop",
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_lg()
                    .overflow_hidden()
                    // Search + New header
                    .child(
                        h_flex()
                            .px_2()
                            .py_1p5()
                            .gap_1p5()
                            .items_center()
                            .border_b_1()
                            .border_color(c::border())
                            .child(
                                Icon::new(IconName::Search)
                                    .xsmall()
                                    .text_color(c::text_subtle()),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Textarea::new(&self.thread_search)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            )
                            .when(!filter.is_empty(), |r| {
                                r.child(
                                    Button::new("picker-search-clear")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.thread_search
                                                .update(cx, |s, cx| s.set_value("", window, cx));
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("picker-new-thread")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("New chat")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.start_new_chat(window, cx);
                                    })),
                            ),
                    )
                    // Scrollable chats + history list
                    .child(
                        v_flex()
                            .id("thread-picker-scroll")
                            .max_h(px(290.))
                            .overflow_y_scroll()
                            .p_1p5()
                            .gap_0p5()
                            .when(!active_rows.is_empty(), |col| {
                                col.child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(c::text_subtle())
                                        .child(format!("OPEN CHATS · {}", active_rows.len())),
                                )
                                .children(active_rows)
                            })
                            .when(!history_rows.is_empty(), |col| {
                                col.child(
                                    div()
                                        .mt_1p5()
                                        .pt_1p5()
                                        .px_2()
                                        .pb_0p5()
                                        .border_t_1()
                                        .border_color(c::border())
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(c::text_subtle())
                                        .child("RECENT"),
                                )
                                .children(history_rows)
                            })
                            .when(!bot_rows.is_empty(), |col| {
                                col.child(
                                    div()
                                        .mt_1p5()
                                        .pt_1p5()
                                        .px_2()
                                        .pb_0p5()
                                        .border_t_1()
                                        .border_color(c::border())
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(c::text_subtle())
                                        .child("START WITH BOT"),
                                )
                                .children(bot_rows)
                            })
                            .when(no_matches, |col| {
                                col.child(menu_note("No matching conversations.".into()))
                            }),
                    )
                    // Quiet footer
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .items_center()
                            .justify_between()
                            .border_t_1()
                            .border_color(c::border())
                            .bg(c::panel())
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Button::new("picker-pin-sidebar")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::PanelLeft)
                                            .label("Pin Chats Sidebar")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.thread_picker_open = false;
                                                if this.view.is_studio_panel() {
                                                    this.show_view(ViewKind::Chat, cx);
                                                }
                                                this.sidebar_open = true;
                                                this.sidebar_mode = SidebarMode::Threads;
                                                this.save_shell_preferences();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("picker-open-bots")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Bot)
                                            .label("Bots")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.thread_picker_open = false;
                                                this.open_view(ViewKind::Bots, cx);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child("Esc to close"),
                            ),
                    ),
            ))
            .into_any_element()
    }

    /// Active-conversation skills popover, shown above the composer while open.
    pub(crate) fn skills_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.skills_menu {
            return div().into_any_element();
        }
        let selected_ids: Vec<String> = self
            .threads
            .get(self.active)
            .map(|t| t.skill_ids.clone())
            .unwrap_or_default();
        let enabled_skills: Vec<_> = self
            .velum_skills
            .iter()
            .filter(|s| s.enabled)
            .cloned()
            .collect();
        let mut rows: Vec<AnyElement> = vec![menu_note(
            "Skills apply on the next turn for this conversation.".into(),
        )];
        if enabled_skills.is_empty() {
            rows.push(menu_note(
                "No enabled skills yet — install or create one in Extensions → Skills.".into(),
            ));
        } else {
            for (ix, skill) in enabled_skills.into_iter().enumerate() {
                let id = skill.manifest.id.clone();
                let active = selected_ids.iter().any(|s| s == &id);
                rows.push(
                    h_flex()
                        .id(("skill-choice", ix))
                        .gap_2()
                        .px_2()
                        .py_1p5()
                        .rounded_md()
                        .cursor_pointer()
                        .when(active, |d| d.bg(c::element_selected()))
                        .when(!active, |d| d.hover(|s| s.bg(c::element_hover())))
                        .child(
                            Icon::new(if active {
                                IconName::Check
                            } else {
                                IconName::BookOpen
                            })
                            .xsmall()
                            .text_color(if active {
                                c::accent()
                            } else {
                                c::text_placeholder()
                            }),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(c::text())
                                        .child(skill.manifest.name),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(skill.manifest.description),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_thread_skill(id.clone(), cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        rows.push(
            h_flex()
                .pt_1()
                .border_t_1()
                .border_color(c::border())
                .child(
                    Button::new("skills-menu-manage")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Settings)
                        .label("Manage Skills & Catalog…")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.skills_menu = false;
                            this.extensions_tab = ExtensionsTab::Skills;
                            this.open_view(ViewKind::Extensions, cx);
                        })),
                )
                .into_any_element(),
        );
        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pb_2()
            .flex()
            .justify_center()
            .child(motion::drawer_rise(
                "skills-menu-rise",
                v_flex()
                    .id("skills-menu-scroll")
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5()
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_lg()
                    .children(rows),
            ))
            .into_any_element()
    }

    /// Unified Provider + Model + Reasoning Effort popover, shown above the composer while open.
    pub(crate) fn model_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.model_menu {
            return div().into_any_element();
        }
        let active_provider = self.active_provider();
        let current_model = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.clone())
            .unwrap_or_default();
        let efforts = self.active_reasoning_efforts();
        let active_effort = self.active_reasoning();

        // 1. Compact Provider pill strip
        let provider_pills: Vec<AnyElement> = match &self.provider_list {
            None => vec![menu_note("Detecting providers…".into())],
            Some(list) => list
                .iter()
                .enumerate()
                .map(|(ix, info)| {
                    let provider = info.id;
                    let selected = provider == active_provider;
                    h_flex()
                        .id(("provider-pill", ix))
                        .px_2()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .radius_control()
                        .border_1()
                        .border_color(if selected { c::accent() } else { c::border() })
                        .bg(if selected {
                            c::element_selected()
                        } else {
                            c::bg()
                        })
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(if selected {
                                c::element_selected()
                            } else {
                                c::element_hover()
                            })
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choose_provider(provider, cx);
                        }))
                        .child(div().size(px(6.)).rounded_full().bg(if info.installed {
                            if selected {
                                c::accent()
                            } else {
                                c::green()
                            }
                        } else {
                            c::border_strong()
                        }))
                        .child(
                            div()
                                .text_meta()
                                .when(selected, |d| d.font_medium())
                                .text_color(if selected {
                                    c::text()
                                } else if info.installed {
                                    c::text_muted()
                                } else {
                                    c::text_subtle()
                                })
                                .child(provider.label()),
                        )
                        .into_any_element()
                })
                .collect(),
        };

        // 2. Model catalog rows for the active provider
        let model_rows: Vec<AnyElement> = match self.catalogs.get(&active_provider) {
            None => vec![menu_note("Loading models…".into())],
            Some(catalog) if catalog.models.is_empty() => {
                vec![menu_note(catalog.notice.clone().unwrap_or_else(|| {
                    "The provider reported no models.".into()
                }))]
            }
            Some(catalog) => catalog
                .models
                .iter()
                .enumerate()
                .map(|(ix, model)| {
                    let selected =
                        model.id == current_model || (current_model.is_empty() && model.is_default);
                    let description = if model.description.is_empty() {
                        model.efforts.join(" · ")
                    } else {
                        model.description.clone()
                    };
                    h_flex()
                        .id(("model-choice", ix))
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .items_center()
                        .radius_control()
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c::element_selected()))
                        .when(!selected, |d| d.hover(|s| s.bg(c::element_hover())))
                        .child(
                            Icon::new(if selected {
                                IconName::Check
                            } else {
                                IconName::Cpu
                            })
                            .xsmall()
                            .text_color(if selected {
                                c::accent()
                            } else {
                                c::text_subtle()
                            }),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_label()
                                        .when(selected, |d| d.font_medium())
                                        .text_color(c::text())
                                        .child(model.label.clone()),
                                )
                                .when(!description.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .truncate()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child(description),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_model(ix, cx)))
                        .into_any_element()
                })
                .collect(),
        };

        let mut card = v_flex()
            .w_full()
            .max_w(px(CONTENT_WIDTH))
            .radius_surface()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::elevated())
            .shadow_lg()
            .overflow_hidden()
            // Provider switcher section
            .child(
                v_flex()
                    .px_2p5()
                    .py_2()
                    .gap_1p5()
                    .bg(c::panel())
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child("PROVIDER"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child("· switching starts a new thread"),
                            )
                            .child(
                                Button::new("model-menu-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.model_menu = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(h_flex().flex_wrap().gap_1().children(provider_pills)),
            )
            // Scrollable model list
            .child(
                v_flex()
                    .id("model-menu-scroll")
                    .max_h(px(210.))
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5()
                    .children(model_rows),
            );

        // 3. Inline segmented Reasoning Effort bar when the model supports it
        if !efforts.is_empty() {
            card = card.child(
                h_flex()
                    .px_2p5()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .bg(c::panel())
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_caption()
                            .font_semibold()
                            .text_color(c::text_subtle())
                            .child("REASONING"),
                    )
                    .child(
                        h_flex()
                            .p_0p5()
                            .gap_0p5()
                            .radius_control()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::bg())
                            .children(efforts.into_iter().enumerate().map(|(ix, effort)| {
                                let selected = effort == active_effort;
                                let choice = effort.clone();
                                let btn = Button::new(("reasoning-seg", ix))
                                    .xsmall()
                                    .label(reasoning_label(&effort))
                                    .tooltip(reasoning_description(&effort));
                                let btn = if selected { btn.primary() } else { btn.ghost() };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.choose_reasoning(choice.clone(), cx);
                                }))
                            })),
                    ),
            );
        }

        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pb_2()
            .flex()
            .justify_center()
            .child(motion::drawer_rise("model-menu-rise", card))
            .into_any_element()
    }

    /// Tool approvals and agent questions waiting on this conversation.
    pub(crate) fn approval_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = self.threads.get(self.active) else {
            return div().into_any_element();
        };
        let pending: Vec<(usize, Request)> = thread
            .approvals
            .requests
            .iter()
            .enumerate()
            .filter(|(_, request)| matches!(request.status.as_str(), "pending" | "submitting"))
            .map(|(ix, request)| (ix, request.clone()))
            .collect();
        if pending.is_empty() {
            return div().into_any_element();
        }
        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex().w_full().max_w(px(CONTENT_WIDTH)).gap_2().children(
                    pending
                        .into_iter()
                        .map(|(ix, request)| self.request_card(ix, request, cx)),
                ),
            )
            .into_any_element()
    }

    /// One approval or question card with its answer buttons.
    pub(crate) fn request_card(
        &self,
        ix: usize,
        request: Request,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let details = request.details.clone();
        let mut card = v_flex()
            .radius_surface()
            .border_1()
            .border_color(c::yellow())
            .bg(c::elevated())
            .shadow_md()
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(if request.kind == "question" {
                            KitIcon::MessageCircle
                        } else {
                            KitIcon::Shield
                        })
                        .small()
                        .text_color(c::yellow()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_body()
                            .font_semibold()
                            .child(request.title.clone()),
                    )
                    .when(!request.tool.is_empty(), |d| {
                        d.child(
                            div()
                                .text_meta()
                                .text_color(c::text_muted())
                                .child(request.tool.clone()),
                        )
                    }),
            )
            .when(!details.is_empty(), |d| {
                d.child(
                    div()
                        .id(("request-details", ix))
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .radius_control()
                        .bg(c::editor_dark())
                        .p_2()
                        .font_family(MONO)
                        .text_meta()
                        .text_color(c::text_muted())
                        .child(details),
                )
            });
        if request.status != "pending" {
            // The decision is on its way to the provider; nothing left to click.
            card = card.child(
                h_flex()
                    .gap_1p5()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child(spinner(("request-wait", ix), c::text_subtle()))
                    .child("Waiting for confirmation…"),
            );
        } else if request.kind == "approval" {
            card = card.child(h_flex().flex_wrap().gap_2().children(
                request.choices.iter().enumerate().map(|(ci, choice)| {
                    let id = choice.id.clone();
                    let primary = choice.rule.is_none()
                        && matches!(choice.scope.as_str(), "once" | "turn")
                        && (choice.decision.starts_with("approved") || choice.decision == "allow");
                    request_button(("choice", ix * 100 + ci), choice.label.clone(), primary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.respond_choice(ix, id.clone(), cx)
                        }))
                }),
            ));
        } else {
            let selections = &self.threads[self.active].selections;
            for (qi, question) in request.questions.iter().enumerate() {
                card = card.child(
                    div()
                        .text_body()
                        .text_color(c::text())
                        .child(question.question.clone()),
                );
                if !question.options.is_empty() {
                    card = card.child(h_flex().flex_wrap().gap_2().children(
                        question.options.iter().enumerate().map(|(oi, option)| {
                            let question_id = question.id.clone();
                            let label = option.label.clone();
                            let max = question.max;
                            let selected = selections
                                .get(&question_id)
                                .is_some_and(|chosen| chosen.contains(&label));
                            request_button(
                                ("option", ix * 1000 + qi * 100 + oi),
                                option.label.clone(),
                                selected,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.toggle_answer(question_id.clone(), label.clone(), max, cx)
                                },
                            ))
                        }),
                    ));
                } else if question.free_text {
                    card = card.child(
                        div()
                            .radius_control()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::editor_dark())
                            .px_2()
                            .py_1()
                            .child(
                                Textarea::new(&self.question_input)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                    );
                }
            }
            card = card.child(
                h_flex()
                    .gap_2()
                    .child(
                        request_button(("decline", ix), "Decline".into(), false).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.respond(ix, None, Vec::new(), true, cx)
                            }),
                        ),
                    )
                    .child(
                        request_button(("answers", ix), "Send answers".into(), true).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.respond_answers(ix, window, cx)
                            }),
                        ),
                    ),
            );
        }
        card.into_any_element()
    }

    /// Live agent plan/todo checklist strip shown above the composer when reported.
    pub(crate) fn todos_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = self.threads.get(self.active) else {
            return div().into_any_element();
        };
        if thread.todos.is_empty() {
            return div().into_any_element();
        }
        let done = thread
            .todos
            .iter()
            .filter(|t| matches!(t.status.as_str(), "done" | "completed"))
            .count();
        let total = thread.todos.len();
        let expanded = self.todos_expanded;
        let visible = if expanded { total } else { 6 };
        let items: Vec<AnyElement> = thread
            .todos
            .iter()
            .take(visible)
            .enumerate()
            .map(|(ix, item)| {
                let is_done = matches!(item.status.as_str(), "done" | "completed");
                let is_active = item.status == "in_progress";
                // Ely-style plan rail: markers sit on a connecting line, done
                // steps go quiet and struck through, the working step shimmers.
                h_flex()
                    .id(("agent-todo", ix))
                    .gap_1p5()
                    .items_center()
                    .text_xs()
                    .text_color(if is_done {
                        c::text_placeholder()
                    } else if is_active {
                        c::text()
                    } else {
                        c::text_muted()
                    })
                    .child(
                        div()
                            .size(px(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(c::surface())
                            .child(if is_done {
                                Icon::new(IconName::Check)
                                    .xsmall()
                                    .text_color(c::green())
                                    .into_any_element()
                            } else if is_active {
                                spinner(("todo-spin", ix), c::accent()).into_any_element()
                            } else {
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(c::border_strong())
                                    .into_any_element()
                            }),
                    )
                    .child(if is_done {
                        div()
                            .flex_1()
                            .truncate()
                            .line_through()
                            .child(item.text.clone())
                            .into_any_element()
                    } else if is_active {
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(crate::motion::shimmer_label(item.text.clone(), c::accent()))
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .truncate()
                            .child(item.text.clone())
                            .into_any_element()
                    })
                    .into_any_element()
            })
            .collect();
        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pb_1p5()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .radius_surface()
                    .border_1()
                    .border_color(c::border())
                    .bg(c::surface())
                    .px_2p5()
                    .py_1p5()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_meta()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child(Icon::new(IconName::Check).xsmall().text_color(c::accent()))
                            .child(div().flex_1().child(format!("AGENT PLAN ({done}/{total})")))
                            .when(total > 6, |row| {
                                row.child(
                                    Button::new("todos-toggle-expand")
                                        .ghost()
                                        .xsmall()
                                        .label(if expanded {
                                            "Collapse".to_owned()
                                        } else {
                                            format!("Show all ({total})")
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.todos_expanded = !this.todos_expanded;
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .h(px(3.))
                            .w_full()
                            .rounded_full()
                            .bg(c::element())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(if total > 0 {
                                        done as f32 / total as f32
                                    } else {
                                        0.
                                    }))
                                    .rounded_full()
                                    .bg(if done == total && total > 0 {
                                        c::green()
                                    } else {
                                        c::accent()
                                    }),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("todos-list-scroll")
                            .relative()
                            .gap_1()
                            .when(expanded && total > 8, |list| {
                                list.max_h(px(200.)).overflow_y_scroll()
                            })
                            .child(
                                div()
                                    .absolute()
                                    .left(px(6.5))
                                    .top(px(7.))
                                    .bottom(px(7.))
                                    .w(px(1.))
                                    .bg(c::border()),
                            )
                            .children(items),
                    ),
            )
            .into_any_element()
    }

    /// Interactive queued messages strip shown directly above the composer when
    /// follow-up prompts are waiting or the queue is paused.
    pub(crate) fn queue_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = self.threads.get(self.active) else {
            return div().into_any_element();
        };
        let queue = &thread.queue;
        if queue.items.is_empty() && !queue.paused {
            return div().into_any_element();
        }
        let count = queue.items.len();
        let paused = queue.paused;
        let reason = queue.reason.clone();
        let rows: Vec<AnyElement> = queue
            .items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let message_id = item.id.clone();
                let preview: String = item
                    .prompt
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or(&item.prompt)
                    .chars()
                    .take(120)
                    .collect();
                h_flex()
                    .id(("queue-item", ix))
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(c::editor_dark())
                    .text_xs()
                    .child(
                        div()
                            .font_family(MONO)
                            .text_color(c::text_placeholder())
                            .child(format!("{}.", ix + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(c::text())
                            .child(preview),
                    )
                    .when(item.remote, |row| {
                        row.child(
                            div()
                                .px_1()
                                .rounded_sm()
                                .bg(c::element())
                                .text_color(c::accent())
                                .child("Remote"),
                        )
                    })
                    .child(
                        div()
                            .id(("queue-edit", ix))
                            .px_1()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_color(c::text_placeholder())
                            .hover(|s| s.bg(c::element_hover()).text_color(c::accent()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let Some(item) = this
                                    .threads
                                    .get(this.active)
                                    .and_then(|t| t.queue.items.get(ix))
                                else {
                                    return;
                                };
                                let prompt = item.prompt.clone();
                                let id = item.id.clone();
                                this.queue_edit = Some(id);
                                this.composer.update(cx, |s, cx| {
                                    s.set_value(prompt, window, cx);
                                    s.focus(window, cx);
                                });
                                cx.notify();
                            }))
                            .child(Icon::new(KitIcon::Pencil).xsmall()),
                    )
                    .child(
                        div()
                            .id(("queue-remove", ix))
                            .px_1()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_color(c::text_placeholder())
                            .hover(|s| s.bg(c::element_hover()).text_color(c::red()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.queue_action(
                                    QueueRequest::Remove {
                                        message_id: message_id.clone(),
                                    },
                                    cx,
                                );
                            }))
                            .child(Icon::new(KitIcon::X).xsmall()),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pb_1p5()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .radius_surface()
                    .border_1()
                    .border_color(if paused { c::yellow() } else { c::border() })
                    .bg(c::surface())
                    .px_2p5()
                    .py_1p5()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_meta()
                            .child(
                                div()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child(format!("QUEUED MESSAGES ({count})")),
                            )
                            .when(paused, |row| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(c::element())
                                        .font_semibold()
                                        .text_color(c::yellow())
                                        .child("Paused"),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                Button::new("queue-pause-resume")
                                    .ghost()
                                    .xsmall()
                                    .label(if paused { "Resume" } else { "Pause" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.queue_action(
                                            if paused {
                                                QueueRequest::Resume {}
                                            } else {
                                                QueueRequest::Pause {}
                                            },
                                            cx,
                                        );
                                    })),
                            )
                            .when(count > 0, |row| {
                                row.child(
                                    Button::new("queue-clear-all")
                                        .ghost()
                                        .xsmall()
                                        .label("Clear")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.queue_action(QueueRequest::Clear {}, cx);
                                        })),
                                )
                            }),
                    )
                    .when_some(reason.filter(|r| !r.is_empty()), |card, reason| {
                        card.child(div().text_xs().text_color(c::yellow()).child(reason))
                    })
                    .when(!rows.is_empty(), |card| {
                        card.child(
                            v_flex()
                                .id("queue-items-scroll")
                                .gap_1()
                                .max_h(px(140.))
                                .overflow_y_scroll()
                                .children(rows),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Antigravity-style live model status monitor and elapsed timer bar shown
    /// directly above the composer while a model is working (and a dismissible
    /// completion summary pill once the turn finishes).
    pub(crate) fn status_monitor_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = self.threads.get(self.active) else {
            return div().into_any_element();
        };
        let monitor = &thread.monitor;
        let active = thread.running || monitor.phase.is_active();
        if !active && !monitor.show_summary() {
            return div().into_any_element();
        }
        let color = phase_color(monitor.phase);
        if !active {
            let summary = monitor.completion_summary();
            return div()
                .flex_none()
                .bg(c::bg())
                .px_4()
                .pb_1()
                .flex()
                .justify_center()
                .child(
                    h_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .px_2()
                        .py_0p5()
                        .gap_1p5()
                        .items_center()
                        .text_caption()
                        .child(phase_indicator("monitor-done-icon", monitor.phase))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(c::text_subtle())
                                .child(summary),
                        )
                        .child(
                            div()
                                .id("monitor-summary-dismiss")
                                .p_0p5()
                                .rounded(px(5.))
                                .cursor_pointer()
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(t) = this.threads.get_mut(this.active) {
                                        t.monitor.dismissed = true;
                                    }
                                    cx.notify();
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        ),
                )
                .into_any_element();
        }

        let headline = monitor.live_headline();
        let elapsed_str = format_elapsed_live(monitor.elapsed());
        let subline = (!monitor.expanded)
            .then(|| monitor.live_subline())
            .flatten();
        let expanded = monitor.expanded;
        let phase_badge = monitor.phase.badge();
        let thinking_dur = monitor.thinking_duration();
        let active_tools = monitor.active_tools.clone();
        let completed_tools = monitor.completed_tools;
        let failed_tools = monitor.failed_tools;
        let output_tokens = monitor.output_tokens;
        let reasoning_tokens = monitor.reasoning_tokens;
        let cached_input_tokens = monitor.cached_input_tokens;
        let streamed_chars = monitor.streamed_chars;
        let quiet_secs = monitor.quiet_seconds();
        let provider_label = thread.provider.label();
        let model_label = self.model_label();
        let effort = self.active_reasoning();
        let model_line = if effort.is_empty() {
            format!("{provider_label} · {model_label}")
        } else {
            format!(
                "{provider_label} · {model_label} · {}",
                reasoning_label(&effort)
            )
        };

        div()
            .flex_none()
            .bg(c::bg())
            .px_4()
            .pb_1()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded(px(10.))
                    .when(expanded, |card| {
                        card.border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .overflow_hidden()
                    })
                    .child(
                        h_flex()
                            .id("status-monitor-header")
                            .px_2()
                            .py_1()
                            .gap_2()
                            .items_center()
                            .rounded(px(8.))
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover().opacity(0.5)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(t) = this.threads.get_mut(this.active) {
                                    t.monitor.expanded = !t.monitor.expanded;
                                }
                                cx.notify();
                            }))
                            .child(pulse_dot("monitor-live-dot", color))
                            .child(
                                div()
                                    .truncate()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(headline),
                            )
                            .when_some(subline, |row, line| {
                                row.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_caption()
                                        .text_color(c::text_subtle())
                                        .child(line),
                                )
                            })
                            .when(
                                !monitor.expanded && monitor.live_subline().is_none(),
                                |row| row.child(div().flex_1()),
                            )
                            .when(expanded, |row| row.child(div().flex_1()))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(elapsed_str.clone()),
                            )
                            .child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall()
                                .text_color(c::text_subtle()),
                            ),
                    )
                    .when(expanded, |card| {
                        let mut stats: Vec<String> = vec![format!("Elapsed {elapsed_str}")];
                        if thinking_dur >= std::time::Duration::from_millis(100) {
                            stats.push(format!(
                                "Thinking {}",
                                format_duration_compact(thinking_dur)
                            ));
                        }
                        if !active_tools.is_empty() || completed_tools > 0 || failed_tools > 0 {
                            let mut tool_summary = format!(
                                "Tools: {} active · {} done",
                                active_tools.len(),
                                completed_tools
                            );
                            if failed_tools > 0 {
                                tool_summary.push_str(&format!(" · {failed_tools} failed"));
                            }
                            stats.push(tool_summary);
                        }
                        if let Some(out) = output_tokens.filter(|n| *n > 0) {
                            stats.push(format!("Output {} tok", format_tokens(out)));
                        } else if streamed_chars >= 40 {
                            stats.push(format!(
                                "Streamed ~{} tok",
                                format_tokens((streamed_chars / 4) as u64)
                            ));
                        }
                        if let Some(rtok) = reasoning_tokens.filter(|n| *n > 0) {
                            stats.push(format!("Reasoning {} tok", format_tokens(rtok)));
                        }
                        if let Some(cached) = cached_input_tokens.filter(|n| *n >= 1000) {
                            stats.push(format!("Cached {} tok", format_tokens(cached)));
                        }
                        if let Some(quiet) = quiet_secs {
                            let hb = if quiet < 2 {
                                "Updated just now".to_owned()
                            } else {
                                format!("Updated {quiet}s ago")
                            };
                            stats.push(hb);
                        }
                        card.child(
                            v_flex()
                                .px_2p5()
                                .py_2()
                                .gap_1p5()
                                .bg(c::editor_dark())
                                .border_t_1()
                                .border_color(c::border())
                                .text_meta()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .text_color(c::text_muted())
                                        .child(Icon::new(IconName::Cpu).xsmall().text_color(color))
                                        .child(div().flex_1().truncate().child(model_line))
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(c::element())
                                                .font_family(MONO)
                                                .text_caption()
                                                .font_semibold()
                                                .text_color(color)
                                                .child(phase_badge),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_color(c::text_subtle())
                                        .child(stats.join(" · ")),
                                )
                                .when(!active_tools.is_empty(), |tray| {
                                    tray.child(v_flex().gap_1().pt_0p5().children(
                                        active_tools.iter().enumerate().map(|(ix, tool)| {
                                            h_flex()
                                                .id(("monitor-active-tool", ix))
                                                .gap_1p5()
                                                .px_2()
                                                .py_0p5()
                                                .radius_control()
                                                .bg(c::surface())
                                                .child(spinner(
                                                    ("monitor-tool-spin", ix),
                                                    c::accent(),
                                                ))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_color(c::text())
                                                        .child(tool.label()),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(MONO)
                                                        .text_color(c::accent())
                                                        .child(format_elapsed_live(tool.elapsed())),
                                                )
                                        }),
                                    ))
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    /// How many rows the open composer popup has; 0 when none is open.
    fn suggestion_len(&self, raw: &str) -> usize {
        if self.suggestion_dismissed {
            return 0;
        }
        let trimmed = raw.trim_start();
        if trimmed.starts_with('/') && !trimmed.contains(' ') {
            slash_matches(trimmed).len()
        } else if let Some(query) = at_query(raw) {
            explorer::filter_files(&self.workspace_files, query, 8).len()
        } else {
            0
        }
    }

    /// Run the slash command, or attach the file, under the popup selection.
    /// Returns false when no popup is open.
    fn accept_composer_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let raw = self.composer.read(cx).value().to_string();
        if self.suggestion_len(&raw) == 0 {
            return false;
        }
        let trimmed = raw.trim_start();
        if trimmed.starts_with('/') && !trimmed.contains(' ') {
            let matches = slash_matches(trimmed);
            let (cmd, _) = matches[self.suggestion_ix.min(matches.len() - 1)];
            if slash_needs_arg(cmd) {
                let prefill = format!("{cmd} ");
                self.composer.update(cx, |s, cx| {
                    s.set_value(prefill, window, cx);
                    s.focus(window, cx);
                });
            } else {
                self.composer
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.try_run_slash_command(cmd, window, cx);
            }
        } else {
            let query = at_query(&raw).unwrap_or_default();
            let hits = explorer::filter_files(&self.workspace_files, query, 8);
            let Some(hit) = hits.get(self.suggestion_ix.min(hits.len() - 1)) else {
                return false;
            };
            let full = hit.path.display().to_string();
            let token = raw.split_whitespace().last().unwrap_or_default();
            let next = raw
                .strip_suffix(token)
                .map(|prefix| prefix.trim_end().to_owned())
                .unwrap_or_else(|| raw.clone());
            self.attach_context_path(full);
            self.composer.update(cx, |s, cx| {
                s.set_value(next, window, cx);
                s.focus(window, cx);
            });
        }
        self.suggestion_ix = 0;
        self.suggestion_dismissed = false;
        cx.notify();
        true
    }

    /// Live `@file` and `/` slash command suggestions directly above the composer.
    pub(crate) fn composer_suggestions(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.suggestion_dismissed {
            return div().into_any_element();
        }
        let raw = self.composer.read(cx).value().to_string();
        let trimmed = raw.trim_start();
        if trimmed.starts_with('/') && !trimmed.contains(' ') {
            let matches = slash_matches(trimmed);
            if matches.is_empty() {
                return div().into_any_element();
            }
            let selected = self.suggestion_ix.min(matches.len() - 1);
            return div()
                .flex_none()
                .bg(c::bg())
                .px_3()
                .pb_1p5()
                .flex()
                .justify_center()
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .radius_surface()
                        .border_1()
                        .border_color(c::border_strong())
                        .bg(c::elevated())
                        .shadow_md()
                        .p_1()
                        .gap_0p5()
                        .children(matches.into_iter().enumerate().map(|(ix, (cmd, desc))| {
                            let run_cmd = cmd.to_owned();
                            h_flex()
                                .id(("slash-cmd", ix))
                                .px_2()
                                .py_1()
                                .gap_2()
                                .radius_control()
                                .cursor_pointer()
                                .when(ix == selected, |d| d.bg(c::element_selected()))
                                .hover(|s| s.bg(c::element_hover()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if slash_needs_arg(&run_cmd) {
                                        let prefill = format!("{run_cmd} ");
                                        this.composer.update(cx, |s, cx| {
                                            s.set_value(prefill, window, cx);
                                            s.focus(window, cx);
                                        });
                                    } else {
                                        this.composer
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this.try_run_slash_command(&run_cmd, window, cx);
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_meta()
                                        .font_semibold()
                                        .text_color(c::accent())
                                        .child(cmd),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .child(desc),
                                )
                        }))
                        .child(suggestion_hint()),
                )
                .into_any_element();
        }
        let last_token = raw.split_whitespace().last().unwrap_or_default();
        let Some(query) = at_query(&raw) else {
            return div().into_any_element();
        };
        let hits = explorer::filter_files(&self.workspace_files, query, 8);
        if hits.is_empty() {
            return div().into_any_element();
        }
        let selected = self.suggestion_ix.min(hits.len() - 1);
        let token_len = last_token.len();
        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pb_1p5()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .children(hits.into_iter().enumerate().map(|(ix, file)| {
                        let full = file.path.display().to_string();
                        let rel = file.rel.clone();
                        h_flex()
                            .id(("at-file", ix))
                            .px_2()
                            .py_1()
                            .gap_2()
                            .radius_control()
                            .cursor_pointer()
                            .when(ix == selected, |d| d.bg(c::element_selected()))
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.attach_context_path(full.clone());
                                let cur = this.composer.read(cx).value().to_string();
                                let next = if let Some(last) = cur
                                    .split_whitespace()
                                    .last()
                                    .filter(|tok| tok.starts_with('@'))
                                {
                                    cur.strip_suffix(last)
                                        .map(|prefix| prefix.trim_end().to_owned())
                                        .unwrap_or_else(|| cur.clone())
                                } else if let Some(end) = cur
                                    .len()
                                    .checked_sub(token_len)
                                    .filter(|&end| cur.is_char_boundary(end))
                                {
                                    cur[..end].trim_end().to_owned()
                                } else {
                                    cur
                                };
                                this.composer.update(cx, |s, cx| {
                                    s.set_value(next, window, cx);
                                    s.focus(window, cx);
                                });
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::FileText)
                                    .xsmall()
                                    .text_color(c::accent()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_meta()
                                    .text_color(c::text())
                                    .child(rel),
                            )
                    }))
                    .child(suggestion_hint()),
            )
            .into_any_element()
    }

    pub(crate) fn composer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let paste_target = cx.entity().clone();
        let composer_focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let live_color = self
            .threads
            .get(self.active)
            .filter(|t| t.running)
            .map(|t| phase_color(t.monitor.phase));
        let pending_context = self
            .threads
            .get(self.active)
            .map(|t| t.pending_context.clone())
            .unwrap_or_default();
        let running = self.threads.get(self.active).is_some_and(|t| t.running);
        let composer_empty =
            self.composer.read(cx).value().trim().is_empty() && pending_context.is_empty();
        // Occupancy chip for the footer; silent until the provider reports it.
        let context_meter = self.threads.get(self.active).and_then(|t| {
            let used = t.context_used?;
            let window = t.context_window.filter(|w| *w > 0)?;
            Some((used, window))
        });
        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pb_3()
            .pt_1()
            .flex()
            .justify_center()
            .child({
                let yolo = self.active_yolo();
                let skill_count = self
                    .threads
                    .get(self.active)
                    .map_or(0, |t| t.skill_ids.len());
                let provider_label = self.active_provider().label();
                let model_label = self.model_label();
                let has_efforts = !self.active_reasoning_efforts().is_empty();
                let effort_label = has_efforts
                    .then(|| self.active_reasoning())
                    .filter(|e| !e.is_empty())
                    .map(|e| reasoning_label(&e));

                let focus_accent = live_color.unwrap_or_else(c::accent);
                let focus_energy = if live_color.is_some() {
                    0.95
                } else if composer_focused {
                    0.82
                } else {
                    0.22
                };
                let card = v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .chamfer_modal()
                    .border_1()
                    .border_color(if composer_focused || live_color.is_some() {
                        focus_accent.opacity(0.85)
                    } else {
                        c::border_strong()
                    })
                    .bg(HudMaterial::modal(
                        c::elevated(),
                        focus_accent,
                        focus_energy,
                        0.72,
                    ))
                    .shadow_md()
                    .child(
                        div()
                            .px_3p5()
                            .pt_2p5()
                            // The popups own Up/Down, Enter/Tab and Esc while
                            // they are open, before the textarea sees them.
                            .capture_key_down(cx.listener(
                                |this, event: &KeyDownEvent, window, cx| {
                                    let raw = this.composer.read(cx).value().to_string();
                                    let len = this.suggestion_len(&raw);
                                    if len == 0 {
                                        // Esc leaves queue-edit mode before it
                                        // reaches the global stop-turn binding.
                                        if this.queue_edit.is_some()
                                            && event
                                                .keystroke
                                                .key
                                                .eq_ignore_ascii_case("escape")
                                        {
                                            this.queue_edit = None;
                                            this.composer.update(cx, |s, cx| {
                                                s.set_value("", window, cx)
                                            });
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                        return;
                                    }
                                    let key = event.keystroke.key.as_str();
                                    let shift = event.keystroke.modifiers.shift;
                                    let handled = if key.eq_ignore_ascii_case("up") {
                                        this.suggestion_ix = if this.suggestion_ix == 0 {
                                            len - 1
                                        } else {
                                            this.suggestion_ix - 1
                                        };
                                        true
                                    } else if key.eq_ignore_ascii_case("down") {
                                        this.suggestion_ix = (this.suggestion_ix + 1) % len;
                                        true
                                    } else if (key.eq_ignore_ascii_case("tab")
                                        || key.eq_ignore_ascii_case("enter"))
                                        && !shift
                                    {
                                        this.accept_composer_suggestion(window, cx)
                                    } else if key.eq_ignore_ascii_case("escape") {
                                        this.suggestion_dismissed = true;
                                        true
                                    } else {
                                        false
                                    };
                                    if handled {
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                },
                            ))
                            .child(
                                Textarea::new(&self.composer)
                                    .appearance(false)
                                    // Just paste: an image or copied file on the
                                    // clipboard attaches to the message instead of
                                    // inserting nothing; `true` consumes the paste,
                                    // plain text falls through to normal insertion.
                                    .on_paste(move |item, _, cx| {
                                        paste_target.update(cx, |this, cx| {
                                            this.attach_clipboard_item(item, cx)
                                        })
                                    }),
                            ),
                    )
                    .when_some(self.queue_edit.clone(), |d, _| {
                        d.child(
                            h_flex()
                                .px_2p5()
                                .pt_1()
                                .gap_1p5()
                                .items_center()
                                .child(Icon::new(IconName::Info).xsmall().text_color(c::yellow()))
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(c::yellow())
                                        .child("Editing a queued message"),
                                )
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .id("queue-edit-cancel")
                                        .px_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_color(c::text_subtle())
                                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.queue_edit = None;
                                            this.composer.update(cx, |s, cx| {
                                                s.set_value("", window, cx);
                                                s.focus(window, cx);
                                            });
                                            cx.notify();
                                        }))
                                        .child(Icon::new(KitIcon::X).xsmall()),
                                ),
                        )
                    })
                    .when(!pending_context.is_empty(), |d| {
                        d.child(h_flex().flex_wrap().px_2p5().pb_1().gap_1().children(
                            pending_context.iter().enumerate().map(|(ix, path)| {
                                let name = path
                                    .trim_end_matches(['\\', '/'])
                                    .rsplit(['\\', '/'])
                                    .next()
                                    .unwrap_or_default()
                                    .to_owned();
                                h_flex()
                                    .id(("context-chip", ix))
                                    .gap_1()
                                    .px_1p5()
                                    .row_compact()
                                    .rounded_full()
                                    .bg(c::element())
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::FileText).xsmall())
                                    .child(name)
                                    .child(Icon::new(KitIcon::X).xsmall())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(t) = this.threads.get_mut(this.active) {
                                            if ix < t.pending_context.len() {
                                                t.pending_context.remove(ix);
                                            }
                                        }
                                        cx.notify();
                                    }))
                            }),
                        ))
                    })
                    // Single calm, non-wrapping minimalist footer bar
                    .child(
                        h_flex()
                            .px_2p5()
                            .pb_2()
                            .pt_1()
                            .gap_1()
                            .items_center()
                            // Left icon cluster: attach, paste image, skills, approval policy
                            .child(
                                icon_button("context", IconName::Plus, "Add file or context")
                                    .on_click(cx.listener(|this, _, _, cx| this.add_context(cx))),
                            )
                            .child(
                                icon_button(
                                    "paste-clip",
                                    IconName::Copy,
                                    "Paste image or file from clipboard",
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.attach_clipboard_media(cx) {
                                        this.notifications.push(crate::Notification {
                                            tab: None,
                                            text: "No image or file on clipboard to attach.".into(),
                                            error: false,
                                        });
                                        cx.notify();
                                    }
                                })),
                            )
                            .child(
                                Button::new("skills-picker")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::BookOpen)
                                    .when(skill_count > 0, |b| b.label(format!("{skill_count}")))
                                    .tooltip(if skill_count > 0 {
                                        format!("{skill_count} active skill(s) — click to manage")
                                    } else {
                                        "Attach conversation skills".into()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.skills_menu = !this.skills_menu;
                                        this.model_menu = false;
                                        this.thread_picker_open = false;
                                        this.more_menu = false;
                                        this.beads_hub.chat_drawer_open = false;
                                        if this.skills_menu {
                                            this.load_velum_skills(cx);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child({
                                let active_bead_id = self
                                    .threads
                                    .get(self.active)
                                    .and_then(|t| t.active_bead_id.clone());
                                let ready_count = self.beads_ready_count();
                                let drawer_open = self.beads_hub.chat_drawer_open;
                                let highlighted = drawer_open || active_bead_id.is_some();
                                let label = if let Some(id) = active_bead_id.as_ref() {
                                    Some(id.clone())
                                } else if ready_count > 0 {
                                    Some(ready_count.to_string())
                                } else {
                                    None
                                };
                                let tip = if let Some(id) = active_bead_id {
                                    format!("Active Bead {id} — click to open Beads drawer (/beads)")
                                } else if ready_count > 0 {
                                    format!("{ready_count} ready bead(s) — click to open Beads drawer (/beads)")
                                } else {
                                    "Velum Beads queue & memory (/beads)".into()
                                };
                                div()
                                    .radius_control()
                                    .when(highlighted, |d| {
                                        d.bg(c::accent().opacity(0.14))
                                            .border_1()
                                            .border_color(c::accent().opacity(0.45))
                                    })
                                    .child(
                                        Button::new("composer-beads-picker")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::CircleCheck)
                                            .when_some(label, |b, lbl| b.label(lbl))
                                            .tooltip(tip)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_chat_beads_drawer(Some(window), cx);
                                            })),
                                    )
                            })
                            .child(
                                div()
                                    .radius_control()
                                    .when(yolo, |d| {
                                        d.bg(c::yellow().opacity(0.14))
                                            .border_1()
                                            .border_color(c::yellow().opacity(0.45))
                                    })
                                    .child(
                                        Button::new("approval-mode")
                                            .ghost()
                                            .xsmall()
                                            .icon(KitIcon::Shield)
                                            .when(yolo, |b| b.label("Auto"))
                                            .tooltip(if yolo {
                                                "Auto-approve tools (YOLO) — click to ask before tools"
                                            } else {
                                                "Ask before tools — click to auto-approve"
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.set_approval_mode(!yolo, cx);
                                            })),
                                    ),
                            )
                            .when_some(context_meter, |row, (used, window)| {
                                let pct = (used as f64 / window as f64) * 100.0;
                                let color = if pct >= 90.0 {
                                    c::red()
                                } else if pct >= 75.0 {
                                    c::yellow()
                                } else {
                                    c::text_subtle()
                                };
                                row.child(
                                    div()
                                        .id("context-meter")
                                        .px_1p5()
                                        .rounded_sm()
                                        .bg(c::element())
                                        .font_family(MONO)
                                        .text_caption()
                                        .text_color(color)
                                        .child(format!(
                                            "{} / {}",
                                            format_tokens(used),
                                            format_tokens(window)
                                        )),
                                )
                            })
                            .child(div().flex_1().min_w_0())
                            // Hermes-style inline Model + Effort trigger
                            .child({
                                let shown_model = if model_label == "Default model" {
                                    provider_label.to_owned()
                                } else {
                                    model_label
                                };
                                let model_tip = format!(
                                    "{provider_label} · {shown_model} — click to change provider, model, or effort"
                                );
                                h_flex()
                                    .id("model-selector")
                                    .min_w_0()
                                    .max_w(px(250.))
                                    .h(px(28.))
                                    .px_2()
                                    .gap_1p5()
                                    .items_center()
                                    .rounded(px(8.))
                                    .when(self.model_menu, |el| el.bg(c::element_selected()))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .tooltip(move |window, cx| {
                                        gpui_component::tooltip::Tooltip::new(model_tip.clone())
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.model_menu = !this.model_menu;
                                        this.skills_menu = false;
                                        this.thread_picker_open = false;
                                        this.more_menu = false;
                                        this.beads_hub.chat_drawer_open = false;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child(shown_model),
                                    )
                                    .when_some(effort_label, |r, eff| {
                                        r.child(
                                            div()
                                                .flex_none()
                                                .text_meta()
                                                .text_color(c::text_muted())
                                                .child(eff),
                                        )
                                    })
                                    .child(
                                        Icon::new(if self.model_menu {
                                            IconName::ChevronUp
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .xsmall()
                                        .text_color(c::text_subtle()),
                                    )
                            })
                            .when(running && !composer_empty && self.queue_edit.is_none(), |el| {
                                el.child(
                                    div()
                                        .id("composer-steer")
                                        .h(px(28.))
                                        .px_2p5()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(c::accent().opacity(0.5))
                                        .bg(c::accent().opacity(0.14))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(c::accent())
                                        .hover(|s| s.bg(c::accent().opacity(0.24)))
                                        .tooltip(|window, cx| {
                                            gpui_component::tooltip::Tooltip::new(
                                                "Steer active turn without interrupting",
                                            )
                                            .build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.steer(window, cx);
                                        }))
                                        .child("Steer"),
                                )
                            })
                            // Iconic Hermes circular 30x30 Stop / Send action button
                            .child(if running && composer_empty && self.queue_edit.is_none() {
                                div()
                                    .id("composer-stop")
                                    .size(px(30.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(c::text())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.85))
                                    .tooltip(|window, cx| {
                                        gpui_component::tooltip::Tooltip::new(
                                            "Stop current turn (Esc)",
                                        )
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                                    .child(Icon::new(IconName::Square).xsmall().text_color(c::bg()))
                                    .into_any_element()
                            } else {
                                let editing = self.queue_edit.is_some();
                                let active_send = !composer_empty || editing;
                                let tip = if editing {
                                    "Update queued message (Enter)"
                                } else if running {
                                    "Queue message (Enter) · Shift+Enter for newline"
                                } else {
                                    "Send (Enter) · Shift+Enter for newline"
                                };
                                div()
                                    .id("send")
                                    .size(px(30.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(if editing {
                                        c::accent()
                                    } else if active_send {
                                        c::text()
                                    } else {
                                        c::element()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .when(active_send, |el| el.hover(|s| s.opacity(0.88)))
                                    .tooltip(move |window, cx| {
                                        gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                                    })
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.send(window, cx)),
                                    )
                                    .child(
                                        Icon::new(if editing {
                                            IconName::Check
                                        } else {
                                            IconName::ArrowUp
                                        })
                                        .xsmall()
                                        .text_color(if active_send {
                                            c::bg()
                                        } else {
                                            c::text_subtle()
                                        }),
                                    )
                                    .into_any_element()
                            }),
                    );
                match live_color {
                    // A running turn makes the composer border breathe in the
                    // phase color, so the message box itself shows that work is on.
                    Some(color) => motion::breathe("composer-live", card, color, |el, col| {
                        el.border_color(col)
                    })
                    .into_any_element(),
                    None => card.into_any_element(),
                }
            })
    }

    /// True until the active thread has anything but status notices in it.
    fn conversation_is_empty(&self) -> bool {
        self.threads.get(self.active).is_some_and(|t| {
            !t.running && t.entries.iter().all(|e| matches!(e, Entry::Notice { .. }))
        })
    }

    /// Shown in place of an empty transcript: Hermes-inspired Command Stage with
    /// live provider pill, 2x2 starter cards, and quick-launch workspace shortcuts.
    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        const STARTERS: [(&str, &str, &str, IconName); 4] = [
            (
                "Map this codebase",
                "Architecture, core crates, and how everything connects",
                "Give me a tour of this codebase: its layout, main modules and how they fit together.",
                IconName::FolderOpen,
            ),
            (
                "Hunt & fix a bug",
                "Isolate root cause and patch cleanly with a test",
                "Look for a bug in the open file, explain it, and propose a fix.",
                IconName::Search,
            ),
            (
                "Write tests first",
                "Fast deterministic unit tests for the active file",
                "Write tests for the code in the open file.",
                IconName::Check,
            ),
            (
                "Audit my git diff",
                "Spot regressions, security gaps, and simplifications",
                "Review my uncommitted changes for bugs and anything that could be simpler.",
                IconName::Replace,
            ),
        ];
        let notices: Vec<(SharedString, bool)> = self
            .threads
            .get(self.active)
            .map(|t| {
                t.entries
                    .iter()
                    .filter_map(|e| match e {
                        Entry::Notice { text, error } => Some((text.clone(), *error)),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let folder = self
            .threads
            .get(self.active)
            .map(|t| t.workspace.clone())
            .unwrap_or_default();
        let folder = folder
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_owned();

        let beads_welcome = self.beads_welcome_strip(cx);

        let starter_card = |ix: usize,
                            (title, sub, prompt, icon): (
            &'static str,
            &'static str,
            &'static str,
            IconName,
        )| {
            let card_accent = c::accent();
            let surf = c::surface();
            v_flex()
                .id(("welcome-starter", ix))
                .flex_1()
                .min_w_0()
                .h(px(74.))
                .px_3()
                .py_2p5()
                .justify_between()
                .chamfer_tile()
                .border_1()
                .border_color(c::border().opacity(0.60))
                .bg(HudMaterial::tile(surf, card_accent, 0.0, 0.0))
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(HudMaterial::tile(surf, card_accent, 0.85, 0.0))
                        .border_color(card_accent.opacity(0.75))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.composer.update(cx, |s, cx| {
                        s.set_value(prompt, window, cx);
                        s.focus(window, cx);
                    });
                    this.send(window, cx);
                }))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(Icon::new(icon).xsmall().text_color(card_accent))
                                .child(
                                    div()
                                        .text_label()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .child(title),
                                ),
                        )
                        .child(
                            Icon::new(IconName::ArrowRight)
                                .xsmall()
                                .text_color(card_accent.opacity(0.8)),
                        ),
                )
                .child(div().text_caption().text_color(c::text_subtle()).child(sub))
        };

        let quick_pill = |id: &'static str, label: &'static str, accent: Hsla, view: ViewKind| {
            crate::hud::HudButton::new(id, label)
                .accent(accent)
                .compact()
                .on_click(cx.listener(move |this, _, _, cx| this.open_view(view, cx)))
                .build()
        };

        v_flex()
            .id("agent-welcome")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .bg(HudMaterial::stage(c::bg(), c::accent(), 0.58, 0.25))
            .items_center()
            .justify_center()
            .px_4()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .items_center()
                                    .child(crate::hud::hud_badge(
                                        "welcome-provider-badge",
                                        format!(
                                            "{} · {}",
                                            self.active_provider().label(),
                                            self.model_label()
                                        ),
                                        c::accent(),
                                        false,
                                    ))
                                    .when(!folder.is_empty(), |row| {
                                        row.child(crate::hud::hud_badge(
                                            "welcome-folder-badge",
                                            folder.clone(),
                                            c::purple(),
                                            false,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .text_xl()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("What are we building today?"),
                            )
                            .child(
                                div()
                                    .text_label()
                                    .text_color(c::text_subtle())
                                    .child("Type @ for files, /bead or /next for Beads, or Steer mid-turn without interrupting."),
                            ),
                    )
                    .child(motion::appear_stagger(
                        "welcome-beads-stagger",
                        0,
                        40,
                        6.0,
                        div().child(beads_welcome),
                    ))
                    .child(
                        v_flex()
                            .gap_2p5()
                            .child(crate::hud::hud_section_header(
                                "01",
                                "Suggested",
                                None,
                                c::accent(),
                            ))
                            .child(motion::appear_stagger(
                                "welcome-suggest-row-0",
                                1,
                                40,
                                6.0,
                                h_flex()
                                    .w_full()
                                    .items_stretch()
                                    .gap_2p5()
                                    .child(starter_card(0, STARTERS[0].clone()))
                                    .child(starter_card(1, STARTERS[1].clone())),
                            ))
                            .child(motion::appear_stagger(
                                "welcome-suggest-row-1",
                                2,
                                40,
                                6.0,
                                h_flex()
                                    .w_full()
                                    .items_stretch()
                                    .gap_2p5()
                                    .child(starter_card(2, STARTERS[2].clone()))
                                    .child(starter_card(3, STARTERS[3].clone())),
                            )),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child("Open"),
                            )
                            .child(quick_pill(
                                "welcome-beads",
                                "Beads",
                                c::accent(),
                                ViewKind::Beads,
                            ))
                            .child(quick_pill(
                                "welcome-market",
                                "Market",
                                c::accent(),
                                ViewKind::Extensions,
                            ))
                            .child(quick_pill(
                                "welcome-routines",
                                "Routines",
                                c::accent(),
                                ViewKind::Automations,
                            ))
                            .child(quick_pill(
                                "welcome-bots",
                                "Bots",
                                c::accent(),
                                ViewKind::Bots,
                            ))
                            .child(quick_pill(
                                "welcome-team",
                                "Team",
                                c::accent(),
                                ViewKind::Team,
                            )),
                    )
                    .children(notices.into_iter().map(|(text, error)| {
                        h_flex()
                            .gap_1p5()
                            .text_meta()
                            .text_color(if error { c::error() } else { c::text_subtle() })
                            .child(dot(if error { c::error() } else { c::success() }))
                            .child(text)
                    })),
            )
    }

    pub(crate) fn agent_panel(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // The transcript is a cached view; tell it (next tick) when the agent
        // starts or stops so its working dots follow along.
        let running = self.threads.get(self.active).is_some_and(|t| t.running);
        if self.transcript.read(cx).busy() != running {
            let transcript = self.transcript.clone();
            cx.defer(move |cx| transcript.update(cx, |t, cx| t.set_busy(running, cx)));
        }
        v_flex()
            .size_full()
            .bg(c::bg())
            .child(self.agent_toolbar(cx))
            .child(self.beads_chat_strip(cx))
            .child(self.thread_picker_menu(cx))
            .child(self.more_menu_panel(cx))
            .child(if self.conversation_is_empty() {
                self.welcome(cx).into_any_element()
            } else {
                self.transcript
                    .clone()
                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full())
                    .into_any_element()
            })
            .child(self.approval_panel(cx))
            .child(self.todos_panel(cx))
            .child(self.status_monitor_panel(cx))
            .child(self.queue_panel(cx))
            .child(self.composer_suggestions(cx))
            .child(self.beads_chat_drawer(cx))
            .child(self.skills_menu(cx))
            .child(self.model_menu(cx))
            .child(self.composer(window, cx))
            // Files dropped anywhere on the chat attach to the next message.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let mut added = 0;
                for path in paths.paths() {
                    this.attach_context_path(path.display().to_string());
                    added += 1;
                }
                if added > 0 {
                    this.toast(
                        format!("Attached {added} item(s) to the message."),
                        crate::workspace::ToastKind::Success,
                        cx,
                    );
                }
                cx.notify();
            }))
            .into_any_element()
    }
}
