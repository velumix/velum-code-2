//! Open conversations and grouped history rows.
use super::*;
use crate::workspace::{relative_time, spinner};

impl Workspace {
    pub(super) fn open_chat_row(
        &self,
        ix: usize,
        t: &crate::sample::Thread,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = ix == self.active;
        let show_close = self.threads.len() > 1;
        let row_group = SharedString::from(format!("sb-chat-{ix}"));
        let bot_dot_color = t.bot_id.as_deref().and_then(|id| {
            self.bots_view
                .as_ref()?
                .profiles
                .iter()
                .find(|p| p.id == id)
                .map(|p| bot_color(&p.color))
        });
        let live_status = if t.running {
            let phase_lbl = match t.monitor.phase {
                crate::status_monitor::ModelPhase::Thinking => "Thinking",
                crate::status_monitor::ModelPhase::RunningTools => "Working",
                crate::status_monitor::ModelPhase::WaitingApproval => "Approval",
                crate::status_monitor::ModelPhase::WaitingQuestion => "Question",
                crate::status_monitor::ModelPhase::Retrying => "Retrying",
                _ => "Working",
            };
            Some((phase_lbl, phase_color(t.monitor.phase)))
        } else {
            None
        };
        h_flex()
            .id(("thread", ix))
            .group(row_group.clone())
            .px_2p5()
            .py(px(7.))
            .gap_2()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(if active {
                c::accent().opacity(0.20)
            } else {
                gpui::transparent_black()
            })
            .cursor_pointer()
            .when(active, |d| {
                d.relative().bg(c::element_selected()).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(px(3.))
                                .rounded_full()
                                .bg(c::accent())
                                .with_animation(
                                    ("chat-selection", ix),
                                    Animation::new(motion::FAST)
                                        .with_easing(motion::ease_out_cubic),
                                    |bar, t| bar.h(px(18. * t)).opacity(t),
                                ),
                        ),
                )
            })
            .when(!active, |d| d.hover(|s| s.bg(c::element_hover())))
            .on_click(cx.listener(move |this, _, _, cx| this.select(ix, cx)))
            .when(t.running, |row| {
                row.child(spinner(("thread-spin", ix), phase_color(t.monitor.phase)))
            })
            .when(!t.running, |row| {
                row.when_some(bot_dot_color, |r, col| r.child(dot(col)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_label()
                    .when(active, |d| d.font_semibold())
                    .text_color(if active { c::text() } else { c::text_muted() })
                    .child(t.title.clone()),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .child(if let Some((lbl, col)) = live_status {
                        div()
                            .text_caption()
                            .font_medium()
                            .text_color(col)
                            .child(lbl)
                            .into_any_element()
                    } else {
                        div()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .child(t.when.clone())
                            .into_any_element()
                    })
                    .when(show_close, |r| {
                        r.child(
                            div()
                                .id(("thread-close", ix))
                                .p_0p5()
                                .rounded(px(5.))
                                .opacity(0.)
                                .group_hover(row_group, |s| s.opacity(1.))
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element()).text_color(c::text()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_thread_at(ix, cx);
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        )
                    }),
            )
            .into_any_element()
    }
    /// Saved conversations grouped cleanly into Today / Yesterday / Earlier.
    pub(super) fn history_section(
        &self,
        filter: &str,
        mode: ChatsFilter,
        active_ws: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if mode == ChatsFilter::Working {
            return Vec::new();
        }
        let open: std::collections::HashSet<&str> = self
            .threads
            .iter()
            .filter_map(|t| t.tab.as_deref())
            .collect();
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let mut today = Vec::new();
        let mut yesterday = Vec::new();
        let mut earlier = Vec::new();

        for (ix, saved) in self
            .history
            .iter()
            .filter(|saved| !open.contains(saved.tab.as_str()))
            .filter(|saved| {
                mode != ChatsFilter::Workspace || saved.workspace.eq_ignore_ascii_case(active_ws)
            })
            .filter(|saved| {
                filter.is_empty()
                    || saved.title.to_ascii_lowercase().contains(filter)
                    || saved.workspace.to_ascii_lowercase().contains(filter)
            })
            .take(36)
            .enumerate()
        {
            let tab = saved.tab.clone();
            let forget_tab = saved.tab.clone();
            let grp = SharedString::from(format!("hist-row-{ix}"));
            let other_ws = !saved.workspace.eq_ignore_ascii_case(active_ws);
            let folder = saved
                .workspace
                .trim_end_matches(['\\', '/'])
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or_default()
                .to_owned();
            let row = h_flex()
                .id((ElementId::from("history"), tab.clone()))
                .group(grp.clone())
                .px_2p5()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(c::element_hover()))
                .on_click(cx.listener(move |this, _, _, cx| this.resume(tab.clone(), cx)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .truncate()
                                .text_label()
                                .text_color(c::text_muted())
                                .child(saved.title.clone()),
                        )
                        .when(other_ws && !folder.is_empty(), |col| {
                            col.child(
                                div()
                                    .truncate()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(folder),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .text_caption()
                                .text_color(c::text_subtle())
                                .child(relative_time(saved.modified)),
                        )
                        .child(
                            div()
                                .id((ElementId::from("history-forget"), forget_tab.clone()))
                                .p_0p5()
                                .rounded(px(5.))
                                .opacity(0.)
                                .group_hover(grp, |s| s.opacity(1.))
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element()).text_color(c::red()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.forget_history(forget_tab.clone(), cx);
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        ),
                )
                .into_any_element();

            let age = now_secs.saturating_sub(saved.modified);
            if age < 86_400 {
                today.push(row);
            } else if age < 172_800 {
                yesterday.push(row);
            } else {
                earlier.push(row);
            }
        }

        let mut section = Vec::new();
        for (label, rows) in [
            ("TODAY", today),
            ("YESTERDAY", yesterday),
            ("EARLIER", earlier),
        ] {
            if rows.is_empty() {
                continue;
            }
            section.push(
                div()
                    .pt_2()
                    .pb_0p5()
                    .px_2p5()
                    .text_caption()
                    .font_semibold()
                    .text_color(c::text_subtle())
                    .child(label)
                    .into_any_element(),
            );
            section.extend(rows);
        }
        section
    }
}
