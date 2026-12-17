//! Docked Velum Agent UI: thread toolbar, Provider/Model/Reasoning popovers,
//! tool approval cards, composer, and agent panel assembly.
mod composer;
mod model_picker;
mod welcome;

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
use crate::status_monitor::{format_duration_compact, format_elapsed_live, ModelPhase};
use crate::ui::UiStyled as _;
use crate::workspace::bots::bot_initials;
use crate::workspace::{
    dot, format_reset_countdown, format_tokens, icon_button, menu_note, pulse_dot,
    reasoning_description, reasoning_label, relative_time, remaining_percent, request_button,
    short_window_label, spinner, window_matches_model,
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
const SLASH_COMMANDS: [(&str, &str); 16] = [
    ("/beads", "Toggle inline Beads queue, memory & molecules"),
    ("/bead", "Create & pin a new bead (/bead <title>)"),
    ("/next", "Claim & work on the next ready bead"),
    ("/done", "Close the active pinned bead (/done [summary])"),
    (
        "/handoff",
        "Hand off active bead to another agent (/handoff [@target] [note])",
    ),
    (
        "/remember",
        "Save a durable Beads memory (/remember key: fact)",
    ),
    ("/new", "Start a new agent thread"),
    ("/diff", "Open Source Control & Git Diff"),
    ("/terminal", "Toggle docked terminal"),
    ("/search", "Open workspace search"),
    ("/colab", "Open Built-in Google Colab Hub"),
    ("/forge", "Open Velum Forge Studio"),
    ("/gojo", "Open Gojo Roblox Studio Mission Control"),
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

        // Always-visible provider remaining-usage / context pill in the Chat toolbar.
        let active_provider = self.active_provider();
        let active_model_id = self.active_model_id();
        let quota_loading = self.provider_quota_loading.contains(&active_provider);
        let quota_windows = self.effective_quota_windows(active_provider);
        let relevant_windows: Vec<_> = {
            let matched: Vec<_> = quota_windows
                .iter()
                .filter(|w| {
                    w.utilization.is_some()
                        && window_matches_model(w, active_provider, &active_model_id)
                })
                .cloned()
                .collect();
            if !matched.is_empty() {
                matched
            } else {
                quota_windows
                    .iter()
                    .filter(|w| w.utilization.is_some())
                    .cloned()
                    .collect()
            }
        };
        let usage_pill: Option<(String, Option<u64>, Hsla, String)> = if !relevant_windows
            .is_empty()
        {
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let min_rem = relevant_windows
                .iter()
                .filter_map(|w| w.utilization.map(remaining_percent))
                .min()
                .unwrap_or(100);
            let color = if min_rem <= 15 {
                c::red()
            } else if min_rem <= 35 {
                c::yellow()
            } else {
                c::green()
            };
            let compact = {
                let tightest = relevant_windows
                    .iter()
                    .min_by_key(|w| remaining_percent(w.utilization.unwrap_or(0.0)))
                    .unwrap_or(&relevant_windows[0]);
                let rem = remaining_percent(tightest.utilization.unwrap_or(0.0));
                format!("{} {}%", short_window_label(&tightest.name), rem)
            };
            let mut tip_parts: Vec<String> =
                vec![format!("{} remaining usage", active_provider.label())];
            for w in &relevant_windows {
                let rem = remaining_percent(w.utilization.unwrap_or(0.0));
                let reset = w
                    .resets_at
                    .and_then(|at| format_reset_countdown(at, now_secs))
                    .map(|r| format!(" (resets {r})"))
                    .unwrap_or_default();
                let prefix = w
                    .group
                    .as_deref()
                    .map(|g| format!("{g} · "))
                    .unwrap_or_default();
                tip_parts.push(format!("{prefix}{}: {rem}% left{reset}", w.name));
            }
            tip_parts.push("Click to view details & refresh".into());
            Some((compact, Some(min_rem), color, tip_parts.join("\n")))
        } else if quota_loading {
            Some((
                "Usage…".into(),
                None,
                c::text_subtle(),
                format!("Checking {} remaining usage…", active_provider.label()),
            ))
        } else if let Some((used, win_opt, estimated)) = thread.and_then(|t| {
            t.context_used
                .map(|u| (u, t.context_window, t.context_estimated))
        }) {
            match win_opt.filter(|w| *w > 0) {
                Some(win) => {
                    let util = (used as f64 / win as f64).clamp(0.0, 1.0);
                    let rem = remaining_percent(util);
                    let color = if rem <= 10 {
                        c::red()
                    } else if rem <= 25 {
                        c::yellow()
                    } else {
                        c::text_muted()
                    };
                    Some((
                        format!("Ctx {rem}%"),
                        Some(rem),
                        color,
                        format!(
                            "Context: {} / {} tokens ({rem}% free) — click for provider usage & model details",
                            format_tokens(used),
                            format_tokens(win)
                        ),
                    ))
                }
                None => {
                    let prefix = if estimated { "~" } else { "" };
                    Some((
                        format!("{prefix}{} tok", format_tokens(used)),
                        None,
                        c::text_muted(),
                        format!(
                            "Context: {prefix}{} tokens — click for provider usage & model details",
                            format_tokens(used)
                        ),
                    ))
                }
            }
        } else {
            Some((
                "Usage".into(),
                None,
                c::text_subtle(),
                format!(
                    "View {} usage limits & active model details",
                    active_provider.label()
                ),
            ))
        };

        let chats_sidebar_open = self.sidebar_open && self.sidebar_mode == SidebarMode::Threads;
        let is_full_chat = self.view == ViewKind::Chat;
        let open_count = self.threads.len();

        let toolbar_frame_btn =
            |id: &'static str, icon: IconName, active: bool, tip: &'static str| {
                let accent = c::accent();
                div()
                    .id(id)
                    .w(px(26.))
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
            .px_2p5()
            .gap_1p5()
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
            // Left: thread picker (takes available width so title never squashes at 430px)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .items_center()
                    .child(if self.chat_title_editing {
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(300.))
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
                            .flex_1()
                            .min_w_0()
                            .max_w(px(320.))
                            .h(px(28.))
                            .px_2()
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
                                gpui_component::tooltip::Tooltip::new(
                                    "Switch chat (Right-click to rename)",
                                )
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
                                this.usage_menu = false;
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
                                let col =
                                    running_phase.map(phase_color).unwrap_or_else(c::accent);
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
                                    .flex_1()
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
                                        .flex_none()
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
                                .flex_none()
                                .px_1p5()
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
                                    this.show_view(ViewKind::Bots, cx);
                                    if let Some(id) = bot_id.clone() {
                                        this.select_bot_profile(id, window, cx);
                                    }
                                }))
                                .child(div().size(px(6.)).flex_none().rounded_full().bg(color))
                                .child(
                                    div()
                                        .max_w(px(80.))
                                        .truncate()
                                        .text_caption()
                                        .font_medium()
                                        .text_color(color)
                                        .child(bot_name),
                                ),
                        )
                    })
                    .when(queued > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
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
                    }),
            )
            // Right: compact usage pill + New + Expand + More
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .when_some(usage_pill, |d, (label, rem_pct, color, tip)| {
                        let open = self.usage_menu;
                        d.child(
                            h_flex()
                                .id("toolbar-usage-pill")
                                .h(px(26.))
                                .px_2()
                                .gap_1()
                                .items_center()
                                .rounded_full()
                                .bg(if open {
                                    c::element_selected()
                                } else {
                                    c::surface()
                                })
                                .border_1()
                                .border_color(if open {
                                    c::accent().opacity(0.65)
                                } else if rem_pct.is_some_and(|r| r <= 35) {
                                    color.opacity(0.55)
                                } else {
                                    c::border()
                                })
                                .cursor_pointer()
                                .hover(|s| {
                                    s.bg(c::element_hover()).border_color(c::border_strong())
                                })
                                .tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(tip.clone())
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let opening = !this.usage_menu;
                                    this.usage_menu = opening;
                                    this.thread_picker_open = false;
                                    this.more_menu = false;
                                    this.model_menu = false;
                                    this.skills_menu = false;
                                    this.beads_hub.chat_drawer_open = false;
                                    if opening {
                                        let p = this.active_provider();
                                        this.ensure_provider_quota(p, false, cx);
                                        this.ensure_catalog(p, cx);
                                    }
                                    cx.notify();
                                }))
                                .child(div().size(px(6.)).flex_none().rounded_full().bg(color))
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_caption()
                                        .font_medium()
                                        .text_color(if rem_pct.is_some_and(|r| r <= 35) {
                                            color
                                        } else {
                                            c::text_muted()
                                        })
                                        .child(label),
                                ),
                        )
                    })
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
                            this.usage_menu = false;
                            this.skills_menu = false;
                            this.beads_hub.chat_drawer_open = false;
                            cx.notify();
                        })),
                    ),
            )
    }

    /// Provider remaining-usage, rate-limit, context, and active model detail popover.
    pub(crate) fn usage_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.usage_menu {
            return div().into_any_element();
        }
        let provider = self.active_provider();
        let active_model_id = self.active_model_id();
        let active_model = self.active_model_entry().cloned();
        let model_label = self.model_label();
        let active_effort = self.active_reasoning();
        let quota = self.provider_quotas.get(&provider);
        let loading = self.provider_quota_loading.contains(&provider);
        let windows = self.effective_quota_windows(provider);
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let thread = self.threads.get(self.active);

        let mut window_rows: Vec<AnyElement> = Vec::new();
        for (ix, w) in windows.iter().enumerate() {
            let Some(util) = w.utilization else {
                continue;
            };
            let rem = remaining_percent(util);
            let bar_color = if rem <= 15 {
                c::red()
            } else if rem <= 35 {
                c::yellow()
            } else {
                c::green()
            };
            let matches_active = window_matches_model(w, provider, &active_model_id);
            let title = match w.group.as_deref() {
                Some(group) if !group.is_empty() => format!("{group} · {}", w.name),
                _ => w.name.clone(),
            };
            let reset_str = w
                .resets_at
                .and_then(|at| format_reset_countdown(at, now_secs))
                .map(|r| format!("Resets {r}"));
            window_rows.push(
                v_flex()
                    .id(("usage-window-row", ix))
                    .px_2()
                    .py_1p5()
                    .gap_1()
                    .radius_control()
                    .bg(if matches_active {
                        c::surface()
                    } else {
                        c::bg()
                    })
                    .border_1()
                    .border_color(if matches_active {
                        c::border()
                    } else {
                        c::border().opacity(0.5)
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_meta()
                                    .when(matches_active, |d| d.font_medium())
                                    .text_color(if matches_active {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .child(title),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .when_some(reset_str, |row, reset| {
                                        row.child(
                                            div()
                                                .text_caption()
                                                .text_color(c::text_subtle())
                                                .child(reset),
                                        )
                                    })
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(bar_color)
                                            .child(format!("{rem}% left")),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .h(px(5.))
                            .w_full()
                            .rounded_full()
                            .bg(c::element())
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative((rem as f32 / 100.0).clamp(0.0, 1.0)))
                                    .rounded_full()
                                    .bg(bar_color),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let plan_label = quota.and_then(|q| q.plan.clone());
        let credits_label = quota.and_then(|q| q.credits.clone());
        let quota_note = quota.and_then(|q| q.note.clone());

        let context_block: Option<AnyElement> = thread.and_then(|t| {
            let used = t.context_used?;
            let prefix = if t.context_estimated { "~" } else { "" };
            let (summary, rem_frac, bar_color) = match t.context_window.filter(|w| *w > 0) {
                Some(win) => {
                    let util = (used as f64 / win as f64).clamp(0.0, 1.0);
                    let rem = remaining_percent(util);
                    let col = if rem <= 10 {
                        c::red()
                    } else if rem <= 25 {
                        c::yellow()
                    } else {
                        c::accent()
                    };
                    (
                        format!(
                            "{prefix}{} / {} tokens · {rem}% free",
                            format_tokens(used),
                            format_tokens(win)
                        ),
                        Some((rem as f32 / 100.0).clamp(0.0, 1.0)),
                        col,
                    )
                }
                None => (
                    format!("{prefix}{} tokens in context", format_tokens(used)),
                    None,
                    c::accent(),
                ),
            };
            let mut turn_bits: Vec<String> = Vec::new();
            if let Some(out) = t.monitor.output_tokens.filter(|n| *n > 0) {
                turn_bits.push(format!("Last output {} tok", format_tokens(out)));
            }
            if let Some(reason) = t.monitor.reasoning_tokens.filter(|n| *n > 0) {
                turn_bits.push(format!("Reasoning {} tok", format_tokens(reason)));
            }
            if let Some(cached) = t.monitor.cached_input_tokens.filter(|n| *n > 0) {
                turn_bits.push(format!("Cached {} tok", format_tokens(cached)));
            }
            Some(
                v_flex()
                    .gap_1()
                    .px_2p5()
                    .py_2()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child("CONVERSATION CONTEXT"),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .child(summary),
                            ),
                    )
                    .when_some(rem_frac, |col, frac| {
                        col.child(
                            div()
                                .h(px(4.))
                                .w_full()
                                .rounded_full()
                                .bg(c::element())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(frac))
                                        .rounded_full()
                                        .bg(bar_color),
                                ),
                        )
                    })
                    .when(!turn_bits.is_empty(), |col| {
                        col.child(
                            div()
                                .font_family(MONO)
                                .text_caption()
                                .text_color(c::text_subtle())
                                .child(turn_bits.join(" · ")),
                        )
                    })
                    .into_any_element(),
            )
        });

        let model_meta_bits: Vec<String> = active_model
            .as_ref()
            .map(|m| {
                let mut bits = Vec::new();
                if !m.input_modalities.is_empty() {
                    bits.push(
                        m.input_modalities
                            .iter()
                            .map(|mod_name| match mod_name.as_str() {
                                "image" => "Vision",
                                "audio" => "Audio",
                                "text" => "Text",
                                other => other,
                            })
                            .collect::<Vec<_>>()
                            .join(" · "),
                    );
                }
                if !m.service_tiers.is_empty() {
                    let tiers: Vec<String> = m
                        .service_tiers
                        .iter()
                        .map(|t| {
                            if t.description.is_empty() {
                                t.label.clone()
                            } else {
                                format!("{} ({})", t.label, t.description)
                            }
                        })
                        .collect();
                    bits.push(tiers.join(" · "));
                }
                bits
            })
            .unwrap_or_default();

        let has_windows = !window_rows.is_empty();
        div()
            .w_full()
            .px_3()
            .pb_2()
            .flex()
            .justify_center()
            .child(motion::dropdown_drop(
                "usage-popover-drop",
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_lg()
                    .overflow_hidden()
                    // Header
                    .child(
                        h_flex()
                            .px_2p5()
                            .py_2()
                            .gap_2()
                            .items_center()
                            .bg(c::panel())
                            .border_b_1()
                            .border_color(c::border())
                            .child(
                                div()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child(format!("{} USAGE & MODEL", provider.label().to_uppercase())),
                            )
                            .when_some(plan_label, |row, plan| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(c::accent().opacity(0.14))
                                        .border_1()
                                        .border_color(c::accent().opacity(0.35))
                                        .text_caption()
                                        .font_medium()
                                        .text_color(c::accent())
                                        .child(plan),
                                )
                            })
                            .when_some(credits_label, |row, creds| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(c::element())
                                        .font_family(MONO)
                                        .text_caption()
                                        .text_color(c::text_muted())
                                        .child(creds),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                Button::new("usage-popover-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::RotateCcw)
                                    .label(if loading { "Refreshing…" } else { "Refresh" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.refresh_catalog_and_quota(provider, cx);
                                    })),
                            )
                            .child(
                                Button::new("usage-popover-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.usage_menu = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    // Quota windows (bounded + scrollable)
                    .child(
                        v_flex()
                            .id("usage-popover-scroll")
                            .max_h(px(260.))
                            .overflow_y_scroll()
                            .p_2()
                            .gap_1p5()
                            .when(has_windows, |col| col.children(window_rows))
                            .when(!has_windows && loading, |col| {
                                col.child(
                                    h_flex()
                                        .px_2()
                                        .py_1()
                                        .gap_1p5()
                                        .items_center()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(spinner("usage-loading-spin", c::accent()))
                                        .child(format!(
                                            "Checking {} remaining usage…",
                                            provider.label()
                                        )),
                                )
                            })
                            .when(!has_windows && !loading, |col| {
                                col.child(menu_note(quota_note.unwrap_or_else(|| {
                                    format!(
                                        "{} does not report account-level remaining quota before a turn.",
                                        provider.label()
                                    )
                                })))
                            }),
                    )
                    // Context section when available
                    .when_some(context_block, |card, block| card.child(block))
                    // Active model details footer
                    .child(
                        v_flex()
                            .px_2p5()
                            .py_2()
                            .gap_1()
                            .bg(c::panel())
                            .border_t_1()
                            .border_color(c::border())
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        Icon::new(IconName::Cpu)
                                            .xsmall()
                                            .text_color(c::accent()),
                                    )
                                    .child(
                                        div()
                                            .text_label()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child(model_label),
                                    )
                                    .when(!active_model_id.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(c::element())
                                                .font_family(MONO)
                                                .text_caption()
                                                .text_color(c::text_muted())
                                                .child(active_model_id),
                                        )
                                    })
                                    .when(!active_effort.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(c::element())
                                                .text_caption()
                                                .text_color(c::text_muted())
                                                .child(format!(
                                                    "Effort: {}",
                                                    reasoning_label(&active_effort)
                                                )),
                                        )
                                    }),
                            )
                            .when_some(
                                active_model
                                    .as_ref()
                                    .map(|m| m.description.as_str())
                                    .filter(|d| !d.is_empty())
                                    .map(str::to_owned),
                                |col, desc| {
                                    col.child(
                                        div()
                                            .text_caption()
                                            .text_color(c::text_muted())
                                            .child(desc),
                                    )
                                },
                            )
                            .when(!model_meta_bits.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_caption()
                                        .text_color(c::text_subtle())
                                        .child(model_meta_bits.join(" · ")),
                                )
                            }),
                    ),
            ))
            .into_any_element()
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
            .w_full()
            .px_3()
            .pb_2()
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
                                                this.show_view(ViewKind::Bots, cx);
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
                            this.show_view(ViewKind::Extensions, cx);
                        })),
                )
                .into_any_element(),
        );
        div()
            .w_full()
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

    fn dismiss_agent_popovers(&mut self, cx: &mut Context<Self>) {
        self.thread_picker_open = false;
        self.usage_menu = false;
        self.more_menu = false;
        self.skills_menu = false;
        self.model_menu = false;
        self.beads_hub.chat_drawer_open = false;
        cx.notify();
    }

    pub(crate) fn agent_panel(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // The transcript is a cached view; tell it (next tick) when the agent
        // starts or stops so its working dots follow along.
        let running = self.threads.get(self.active).is_some_and(|t| t.running);
        if self.transcript.read(cx).busy() != running {
            let transcript = self.transcript.clone();
            cx.defer(move |cx| transcript.update(cx, |t, cx| t.set_busy(running, cx)));
        }
        let top_overlay_open = self.thread_picker_open || self.usage_menu || self.more_menu;
        let bottom_overlay_open =
            self.beads_hub.chat_drawer_open || self.skills_menu || self.model_menu;
        v_flex()
            .relative()
            .size_full()
            .bg(c::bg())
            .child(self.agent_toolbar(cx))
            .child(self.beads_chat_strip(cx))
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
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
                    .when(bottom_overlay_open, |panel| {
                        panel.child(
                            div()
                                .id("agent-bottom-popover-scrim")
                                .absolute()
                                .inset_0()
                                .flex()
                                .flex_col()
                                .justify_end()
                                .items_center()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.dismiss_agent_popovers(cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(px(CONTENT_WIDTH + 24.))
                                        .occlude()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .when(self.beads_hub.chat_drawer_open, |d| {
                                            d.child(self.beads_chat_drawer(cx))
                                        })
                                        .when(self.skills_menu, |d| d.child(self.skills_menu(cx)))
                                        .when(self.model_menu, |d| d.child(self.model_menu(cx))),
                                ),
                        )
                    }),
            )
            .child(self.composer(window, cx))
            .when(top_overlay_open, |panel| {
                panel.child(
                    div()
                        .id("agent-top-popover-scrim")
                        .absolute()
                        .inset_0()
                        .pt(px(46.))
                        .flex()
                        .items_start()
                        .when(self.more_menu, |d| d.justify_end())
                        .when(!self.more_menu, |d| d.justify_center())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.dismiss_agent_popovers(cx);
                            }),
                        )
                        .child(
                            div()
                                .when(!self.more_menu, |d| {
                                    d.w_full().max_w(px(CONTENT_WIDTH + 24.))
                                })
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .when(self.usage_menu, |d| d.child(self.usage_popover(cx)))
                                .when(self.thread_picker_open, |d| {
                                    d.child(self.thread_picker_menu(cx))
                                })
                                .when(self.more_menu, |d| d.child(self.more_menu_panel(cx))),
                        ),
                )
            })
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
