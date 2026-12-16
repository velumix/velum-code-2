//! Conversation navigation and workspace status.
mod controls;
mod rows;
use super::*;
use crate::panels::bot_color;
use crate::workspace::bots::bot_initials;
use crate::{motion, ChatsFilter};

impl Workspace {
    pub(super) fn chats_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread_filter = self
            .thread_search
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let search_visible = self.chats_search_open || !thread_filter.is_empty();
        let filter_mode = self.chats_filter;
        let active_ws = self.workspace_path();
        let ws_folder = active_ws
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("This device")
            .to_owned();

        let (conn_dot_color, conn_label, conn_pulsing) = match &self.backend {
            Backend::Ready { .. } => (c::green(), "Connected", false),
            Backend::Starting => (c::accent(), "Starting…", true),
            Backend::Failed(_) => (c::red(), "Offline", false),
        };

        // Determine active agent identity (Bot profile or active Provider).
        let active_thread = self.threads.get(self.active);
        let (agent_name, agent_accent, agent_initials): (String, Hsla, Option<String>) =
            if let Some(t) = active_thread.filter(|t| t.bot_id.is_some() && !t.bot.is_empty()) {
                let col = t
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
                (t.bot.to_string(), col, Some(bot_initials(t.bot.as_ref())))
            } else {
                let provider_name = self.active_provider().label();
                (format!("Velum · {provider_name}"), c::accent(), None)
            };

        let mut distinct_agents: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for t in &self.threads {
            let key = t
                .bot_id
                .clone()
                .unwrap_or_else(|| t.provider.label().to_owned());
            distinct_agents.insert(key);
        }
        let agent_count = distinct_agents.len().max(1);
        let total_open = self.threads.len();
        let running_count = self.threads.iter().filter(|t| t.running).count();
        let agent_sub = if running_count > 0 {
            format!(
                "{total_open} {} · {running_count} working",
                if total_open == 1 { "chat" } else { "chats" }
            )
        } else {
            format!(
                "{total_open} {}",
                if total_open == 1 { "chat" } else { "chats" }
            )
        };

        let active_rows: Vec<AnyElement> = self
            .threads
            .iter()
            .enumerate()
            .filter_map(|(ix, t)| {
                if filter_mode == ChatsFilter::Working && !t.running {
                    return None;
                }
                if filter_mode == ChatsFilter::Workspace
                    && !t.workspace.is_empty()
                    && !t.workspace.eq_ignore_ascii_case(&active_ws)
                {
                    return None;
                }
                if !thread_filter.is_empty()
                    && !t.title.to_ascii_lowercase().contains(&thread_filter)
                    && !t.bot.to_ascii_lowercase().contains(&thread_filter)
                    && !t
                        .provider
                        .label()
                        .to_ascii_lowercase()
                        .contains(&thread_filter)
                {
                    return None;
                }
                Some(self.open_chat_row(ix, t, cx))
            })
            .collect();

        let history_rows = self.history_section(&thread_filter, filter_mode, &active_ws, cx);
        let empty_search = (!thread_filter.is_empty() || filter_mode != ChatsFilter::All)
            && active_rows.is_empty()
            && history_rows.is_empty();

        v_flex()
            .size_full()
            .bg(c::panel())
            .text_color(c::panel_fg())
            .child(self.chat_controls(search_visible, thread_filter.is_empty(), cx))
            // Agent count and shortcut
            .child(
                h_flex()
                    .flex_none()
                    .mx_2p5()
                    .pt_2()
                    .pb_1p5()
                    .px_0p5()
                    .gap_2()
                    .items_center()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .font_medium()
                            .text_color(c::text_muted())
                            .child("Agents"),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py(px(1.))
                            .rounded_full()
                            .bg(c::accent().opacity(0.18))
                            .text_caption()
                            .font_semibold()
                            .text_color(c::accent())
                            .child(agent_count.to_string()),
                    )
                    .child(
                        icon_button(
                            "chats-open-bots",
                            IconName::Bot,
                            "Open Bots & Agents Studio",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_view(ViewKind::Bots, cx);
                        })),
                    ),
            )
            // Open threads and saved sessions
            .child(
                v_flex()
                    .id("thread-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_3()
                    .gap_1p5()
                    .child(
                        v_flex()
                            .w_full()
                            .rounded(px(12.))
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::border())
                            .p_2()
                            .gap_1p5()
                            // Device / Workspace header row
                            .child(
                                h_flex()
                                    .id("chats-device-header")
                                    .px_1()
                                    .py_0p5()
                                    .gap_1p5()
                                    .items_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover().opacity(0.6)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.chats_device_collapsed = !this.chats_device_collapsed;
                                        cx.notify();
                                    }))
                                    .child(if conn_pulsing {
                                        pulse_dot("chats-conn-dot", conn_dot_color)
                                            .into_any_element()
                                    } else {
                                        dot(conn_dot_color).into_any_element()
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_label()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child(ws_folder),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_caption()
                                            .text_color(conn_dot_color)
                                            .child(conn_label),
                                    )
                                    .child(
                                        div()
                                            .id("chats-device-new")
                                            .p_0p5()
                                            .rounded(px(5.))
                                            .text_color(c::text_subtle())
                                            .hover(|s| s.bg(c::element()).text_color(c::accent()))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.start_new_chat(window, cx);
                                            }))
                                            .child(Icon::new(IconName::Plus).xsmall()),
                                    )
                                    .child(
                                        Icon::new(if self.chats_device_collapsed {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronUp
                                        })
                                        .xsmall()
                                        .text_color(c::text_subtle()),
                                    ),
                            )
                            // Active Agent Hero Card + nested chat rows
                            .when(!self.chats_device_collapsed, |card| {
                                card.child(
                                    h_flex()
                                        .id("chats-agent-hero")
                                        .w_full()
                                        .px_2p5()
                                        .py_2()
                                        .gap_2p5()
                                        .items_center()
                                        .rounded(px(9.))
                                        .bg(agent_accent.opacity(0.08))
                                        .border_1()
                                        .border_color(agent_accent.opacity(0.22))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(agent_accent.opacity(0.14)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.chats_agent_collapsed =
                                                !this.chats_agent_collapsed;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .size(px(28.))
                                                .flex_none()
                                                .rounded_full()
                                                .bg(agent_accent)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_caption()
                                                .font_semibold()
                                                .text_color(c::bg())
                                                .child(if let Some(init) = agent_initials {
                                                    init.into_any_element()
                                                } else {
                                                    Icon::new(IconName::Bot)
                                                        .small()
                                                        .text_color(c::bg())
                                                        .into_any_element()
                                                }),
                                        )
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(px(1.))
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_label()
                                                        .font_semibold()
                                                        .text_color(c::text())
                                                        .child(agent_name),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_caption()
                                                        .text_color(c::text_muted())
                                                        .child(agent_sub),
                                                ),
                                        )
                                        .child(
                                            Icon::new(if self.chats_agent_collapsed {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronUp
                                            })
                                            .xsmall()
                                            .text_color(c::text_muted()),
                                        ),
                                )
                                .when(
                                    !self.chats_agent_collapsed,
                                    |c_box| {
                                        c_box.child(motion::fade_in(
                                            "open-chats-in",
                                            v_flex().w_full().gap_0p5().children(active_rows).when(
                                                self.threads.is_empty()
                                                    && filter_mode == ChatsFilter::All
                                                    && thread_filter.is_empty(),
                                                |rows| {
                                                    rows.child(
                                                        div()
                                                            .px_2()
                                                            .py_2()
                                                            .text_caption()
                                                            .text_color(c::text_subtle())
                                                            .child("No open chats yet."),
                                                    )
                                                },
                                            ),
                                        ))
                                    },
                                )
                            }),
                    )
                    .children(history_rows)
                    .when(empty_search, |list| {
                        list.child(
                            div()
                                .px_3()
                                .py_4()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child("No matching chats."),
                        )
                    }),
            )
    }
}
