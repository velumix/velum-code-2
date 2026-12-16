//! Sidebar actions, search field and filter chip.
use super::*;
use crate::MONO;
use gpui_component::input::Textarea;

impl Workspace {
    pub(super) fn chat_controls(
        &self,
        search_visible: bool,
        query_empty: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let filter_mode = self.chats_filter;
        let keycap = |label: &'static str| {
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(px(4.))
                .bg(c::element())
                .border_1()
                .border_color(c::border())
                .font_family(MONO)
                .text_size(px(10.))
                .font_medium()
                .text_color(c::text_subtle())
                .child(label)
        };

        let header_icon_btn =
            |id: &'static str, icon: IconName, active: bool, tip: &'static str| {
                div()
                    .id(id)
                    .w(px(26.))
                    .h(px(26.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if active {
                        c::accent().opacity(0.6)
                    } else {
                        c::border()
                    })
                    .bg(if active {
                        c::element_selected()
                    } else {
                        c::surface()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(if active { c::accent() } else { c::text_muted() })
                    .hover(|s| {
                        s.bg(c::element_hover())
                            .border_color(c::border_strong())
                            .text_color(c::text())
                    })
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                    })
                    .child(Icon::new(icon).xsmall())
            };

        let filter_tip = match filter_mode {
            ChatsFilter::All => "Filter chats (All — click for Working)",
            ChatsFilter::Working => "Filter chats (Working — click for This workspace)",
            ChatsFilter::Workspace => "Filter chats (This workspace — click for All)",
        };

        v_flex()
            .flex_none()
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .pt_3()
                    .pb_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(rems(1.1875))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c::text())
                            .child("Chats"),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                header_icon_btn(
                                    "chats-filter-btn",
                                    IconName::Settings2,
                                    filter_mode != ChatsFilter::All,
                                    filter_tip,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.chats_filter = this.chats_filter.next();
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                header_icon_btn(
                                    "chats-search-toggle",
                                    IconName::Search,
                                    search_visible,
                                    "Search chats",
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if this.chats_search_open
                                            && this.thread_search.read(cx).value().trim().is_empty()
                                        {
                                            this.chats_search_open = false;
                                        } else {
                                            this.chats_search_open = true;
                                            this.thread_search
                                                .update(cx, |s, cx| s.focus(window, cx));
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            // New chat shortcut
            .child(
                div().flex_none().px_2p5().pb_2p5().child(
                    h_flex()
                        .id("sidebar-new-chat-btn")
                        .w_full()
                        .h(px(38.))
                        .px_3()
                        .gap_2()
                        .items_center()
                        .rounded(px(9.))
                        .bg(c::accent().opacity(0.10))
                        .border_1()
                        .border_color(c::accent().opacity(0.30))
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(c::accent().opacity(0.17))
                                .border_color(c::accent().opacity(0.55))
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_new_chat(window, cx);
                        }))
                        .child(Icon::new(IconName::Plus).xsmall().text_color(c::accent()))
                        .child(
                            div()
                                .flex_1()
                                .text_label()
                                .font_medium()
                                .text_color(c::text())
                                .child("New chat"),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .items_center()
                                .child(keycap("CTRL"))
                                .child(keycap("N")),
                        ),
                ),
            )
            // Search and active filter
            .when(search_visible, |col| {
                col.child(motion::appear(
                    "chat-search-in",
                    div().flex_none().px_2p5().pb_2().child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .px_2p5()
                            .py_0p5()
                            .items_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(if query_empty {
                                c::border_strong()
                            } else {
                                c::accent()
                            })
                            .bg(c::bg())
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
                            .child(
                                div()
                                    .id("thread-search-clear")
                                    .cursor_pointer()
                                    .text_color(c::text_subtle())
                                    .hover(|s| s.text_color(c::text()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.thread_search
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this.chats_search_open = false;
                                        cx.notify();
                                    }))
                                    .child(Icon::new(IconName::Close).xsmall()),
                            ),
                    ),
                ))
            })
            .when(filter_mode != ChatsFilter::All, |col| {
                col.child(motion::fade_in(
                    "chat-filter-in",
                    h_flex()
                        .flex_none()
                        .px_3()
                        .pb_2()
                        .gap_1p5()
                        .items_center()
                        .child(
                            h_flex()
                                .id("chats-filter-clear")
                                .px_2()
                                .py_0p5()
                                .gap_1()
                                .items_center()
                                .rounded_full()
                                .bg(c::accent().opacity(0.14))
                                .border_1()
                                .border_color(c::accent().opacity(0.4))
                                .cursor_pointer()
                                .text_caption()
                                .font_medium()
                                .text_color(c::accent())
                                .hover(|s| s.bg(c::accent().opacity(0.22)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.chats_filter = ChatsFilter::All;
                                    cx.notify();
                                }))
                                .child(format!("Filter: {}", filter_mode.label()))
                                .child(Icon::new(IconName::Close).xsmall()),
                        ),
                ))
            })
    }
}
