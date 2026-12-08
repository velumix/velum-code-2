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

use crate::backend::Request;
use crate::palette as c;
use crate::workspace::{
    icon_button, menu_note, pill, reasoning_description, reasoning_label, request_button, spinner,
};
use crate::{SidebarMode, ViewKind, Workspace, CONTENT_WIDTH, MONO};

impl Workspace {
    pub(crate) fn agent_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.threads.get(self.active);
        let title = thread
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Velum Code".into());
        let running = thread.is_some_and(|t| t.running);
        h_flex()
            .h(px(34.))
            .px_3()
            .gap_2()
            .flex_none()
            .bg(c::bg())
            .border_b_1()
            .border_color(c::border())
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(title),
            )
            .when(running, |d| {
                d.child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(c::accent())
                        .child(spinner("toolbar-working", c::accent()))
                        .child("Working"),
                )
                .child(
                    Button::new("stop")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Square)
                        .label("Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
            })
            .child(
                icon_button("history", IconName::Inbox, "Threads & History").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.sidebar_open = true;
                        this.sidebar_mode = SidebarMode::Threads;
                        this.save_shell_preferences();
                        cx.notify();
                    },
                )),
            )
            .child(
                icon_button(
                    "expand-agent",
                    if self.view == ViewKind::Chat {
                        IconName::Minimize
                    } else {
                        IconName::Maximize
                    },
                    if self.view == ViewKind::Chat {
                        "Dock Agent beside Editor"
                    } else {
                        "Maximize Agent Chat"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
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
                icon_button("more", IconName::Ellipsis, "More").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.more_menu = !this.more_menu;
                        cx.notify();
                    },
                )),
            )
    }

    /// The provider list, shown above the composer while open.
    pub(crate) fn provider_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.provider_menu {
            return div().into_any_element();
        }
        let current = self.active_provider();
        let mut rows: Vec<AnyElement> = vec![menu_note(
            "Choosing a different provider starts a new conversation.".into(),
        )];
        match &self.provider_list {
            None => rows.push(menu_note("Checking installed providers…".into())),
            Some(list) => rows.extend(list.iter().enumerate().map(|(ix, info)| {
                let provider = info.id;
                let selected = provider == current;
                let subtitle = if info.installed {
                    provider.command().to_owned()
                } else {
                    format!("{} · CLI not installed", provider.command())
                };
                h_flex()
                    .id(("provider-choice", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(c::element_selected()))
                    .when(!selected, |d| d.hover(|s| s.bg(c::element_hover())))
                    .child(
                        Icon::new(if selected {
                            IconName::Check
                        } else {
                            IconName::Bot
                        })
                        .xsmall()
                        .text_color(if selected {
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
                                    .text_color(if info.installed {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .child(provider.label()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child(subtitle),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_provider(provider, cx)))
                    .into_any_element()
            })),
        }
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .children(rows),
            )
            .into_any_element()
    }

    /// The model catalog, shown above the composer while open.
    pub(crate) fn model_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.model_menu {
            return div().into_any_element();
        }
        let current = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.clone())
            .unwrap_or_default();
        let rows: Vec<AnyElement> = match self.catalogs.get(&self.active_provider()) {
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
                    let selected = model.id == current || (current.is_empty() && model.is_default);
                    let description = if model.description.is_empty() {
                        model.efforts.join(", ")
                    } else {
                        model.description.clone()
                    };
                    h_flex()
                        .id(("model-choice", ix))
                        .gap_2()
                        .px_2()
                        .py_1p5()
                        .rounded_md()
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
                                        .child(model.label.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(description),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_model(ix, cx)))
                        .into_any_element()
                })
                .collect(),
        };
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .children(rows),
            )
            .into_any_element()
    }

    /// Reasoning effort picker, shown above the composer while open.
    pub(crate) fn reasoning_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.reasoning_menu {
            return div().into_any_element();
        }
        let efforts = self.active_reasoning_efforts();
        let active = self.active_reasoning();
        let mut rows: Vec<AnyElement> = vec![menu_note(format!(
            "Reasoning effort for {}",
            self.model_label()
        ))];
        if efforts.is_empty() {
            rows.push(menu_note(
                "This model does not expose configurable reasoning effort.".into(),
            ));
        } else {
            for (ix, effort) in efforts.into_iter().enumerate() {
                let selected = effort == active;
                let choice = effort.clone();
                rows.push(
                    h_flex()
                        .id(("reasoning-choice", ix))
                        .gap_2()
                        .px_2()
                        .py_1p5()
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c::element_selected()))
                        .when(!selected, |d| d.hover(|s| s.bg(c::element_hover())))
                        .child(
                            Icon::new(if selected {
                                IconName::Check
                            } else {
                                IconName::Settings2
                            })
                            .xsmall()
                            .text_color(if selected {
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
                                        .child(reasoning_label(&effort)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(reasoning_description(&effort)),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choose_reasoning(choice.clone(), cx)
                        }))
                        .into_any_element(),
                );
            }
        }
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .children(rows),
            )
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
            .px_6()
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
        let details: String = request.details.chars().take(1500).collect();
        let mut card = v_flex()
            .rounded_lg()
            .border_1()
            .border_color(c::yellow())
            .bg(c::surface())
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
                            .text_sm()
                            .font_semibold()
                            .child(request.title.clone()),
                    )
                    .when(!request.tool.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(request.tool.clone()),
                        )
                    }),
            )
            .when(!details.is_empty(), |d| {
                d.child(
                    div()
                        .max_h(px(170.))
                        .overflow_hidden()
                        .rounded_md()
                        .bg(c::editor_dark())
                        .p_2()
                        .font_family(MONO)
                        .text_xs()
                        .text_color(c::text_muted())
                        .child(details),
                )
            });
        if request.status != "pending" {
            // The decision is on its way to the provider; nothing left to click.
            card = card.child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(c::text_placeholder())
                    .child(spinner(("request-wait", ix), c::text_placeholder()))
                    .child("Waiting for confirmation…"),
            );
        } else if request.kind == "approval" {
            card = card.child(h_flex().flex_wrap().gap_2().children(
                request.choices.iter().enumerate().map(|(ci, choice)| {
                    let id = choice.id.clone();
                    let primary =
                        choice.rule.is_none() && matches!(choice.scope.as_str(), "once" | "turn");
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
                        .text_sm()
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
                    card = card.child(div().text_xs().text_color(c::text_placeholder()).child(
                        "Free-text answers aren't available in this shell yet; decline and ask in the composer.",
                    ));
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
                            cx.listener(move |this, _, _, cx| this.respond_answers(ix, cx)),
                        ),
                    ),
            );
        }
        card.into_any_element()
    }

    pub(crate) fn composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_3()
            .pt_1()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .child(
                        div()
                            .px_1()
                            .pt_1()
                            .child(Textarea::new(&self.composer).appearance(false)),
                    )
                    .when(!self.pending_context.is_empty(), |d| {
                        d.child(h_flex().flex_wrap().px_2().pb_1().gap_1().children(
                            self.pending_context.iter().enumerate().map(|(ix, path)| {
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
                                    .h(px(20.))
                                    .rounded_full()
                                    .bg(c::element())
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::FileText).xsmall())
                                    .child(name)
                                    .child(Icon::new(KitIcon::X).xsmall())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pending_context.remove(ix);
                                        cx.notify();
                                    }))
                            }),
                        ))
                    })
                    .child(
                        h_flex()
                            .px_2()
                            .pb_2()
                            .gap_1()
                            .child(
                                pill("context", IconName::Plus, "Add context")
                                    .on_click(cx.listener(|this, _, _, cx| this.add_context(cx))),
                            )
                            .child(
                                h_flex()
                                    .id("approval-mode")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(if self.yolo {
                                        c::yellow()
                                    } else {
                                        c::text_muted()
                                    })
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Settings2).xsmall())
                                    .child(if self.yolo {
                                        "Auto-approve tools"
                                    } else {
                                        "Ask before tools"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.yolo = !this.yolo;
                                        this.save_shell_preferences();
                                        cx.notify();
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .id("provider")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(if self.provider_menu {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Bot).xsmall())
                                    .child(self.active_provider().label())
                                    .child(Icon::new(IconName::ChevronDown).xsmall())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.provider_menu = !this.provider_menu;
                                        this.model_menu = false;
                                        this.reasoning_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                h_flex()
                                    .id("model")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(if self.model_menu {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Cpu).xsmall())
                                    .child(self.model_label())
                                    .child(Icon::new(IconName::ChevronDown).xsmall())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.model_menu = !this.model_menu;
                                        this.provider_menu = false;
                                        this.reasoning_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .when(!self.active_reasoning_efforts().is_empty(), |row| {
                                let effort = self.active_reasoning();
                                row.child(
                                    h_flex()
                                        .id("reasoning")
                                        .gap_1()
                                        .px_2()
                                        .h(px(24.))
                                        .rounded_md()
                                        .text_xs()
                                        .text_color(if self.reasoning_menu {
                                            c::accent()
                                        } else {
                                            c::text_muted()
                                        })
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c::element_hover()))
                                        .child(Icon::new(IconName::Settings2).xsmall())
                                        .child(reasoning_label(&effort))
                                        .child(Icon::new(IconName::ChevronDown).xsmall())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reasoning_menu = !this.reasoning_menu;
                                            this.provider_menu = false;
                                            this.model_menu = false;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("send")
                                    .primary()
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .tooltip("Send")
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.send(window, cx)),
                                    ),
                            ),
                    ),
            )
    }

    pub(crate) fn agent_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .bg(c::bg())
            .child(self.agent_toolbar(cx))
            .child(self.more_menu_panel(cx))
            .child(
                self.transcript
                    .clone()
                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
            )
            .child(self.approval_panel(cx))
            .child(self.provider_menu(cx))
            .child(self.model_menu(cx))
            .child(self.reasoning_menu(cx))
            .child(self.composer(cx))
            .into_any_element()
    }
}
