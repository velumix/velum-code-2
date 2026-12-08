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
use crate::explorer;
use crate::palette as c;
use crate::workspace::{
    format_tokens, icon_button, menu_note, pill, reasoning_description, reasoning_label,
    request_button, spinner,
};
use crate::{SidebarMode, ViewKind, Workspace, CONTENT_WIDTH, MONO};

impl Workspace {
    pub(crate) fn agent_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.threads.get(self.active);
        let title = thread
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Velum Code".into());
        let running = thread.is_some_and(|t| t.running);
        let queued = thread.map_or(0, |t| t.queued_count);
        let usage_badge = thread.and_then(|t| {
            let used = t.context_used?;
            let (label, color) = match t.context_window {
                Some(win) if win > 0 => {
                    let pct = (used as f64 / win as f64) * 100.0;
                    let color = if pct >= 90.0 {
                        c::red()
                    } else if pct >= 75.0 {
                        c::yellow()
                    } else {
                        c::text_placeholder()
                    };
                    (
                        format!("{} / {}", format_tokens(used), format_tokens(win)),
                        color,
                    )
                }
                _ => (
                    format!("{} tok", format_tokens(used)),
                    c::text_placeholder(),
                ),
            };
            Some((label, color))
        });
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
            .when_some(usage_badge, |d, (label, color)| {
                d.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(c::surface())
                        .text_xs()
                        .text_color(color)
                        .child(label),
                )
            })
            .when(queued > 0, |d| {
                d.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(c::element())
                        .text_xs()
                        .text_color(c::yellow())
                        .child(format!("+{queued} queued")),
                )
            })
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
                    .id("provider-menu-scroll")
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .max_h(px(260.))
                    .overflow_y_scroll()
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
                    .id("model-menu-scroll")
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .max_h(px(260.))
                    .overflow_y_scroll()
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
                    .id("reasoning-menu-scroll")
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .max_h(px(260.))
                    .overflow_y_scroll()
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
        let details = request.details.clone();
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
                        .id(("request-details", ix))
                        .max_h(px(220.))
                        .overflow_y_scroll()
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
                    card = card.child(
                        div()
                            .rounded_md()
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
    pub(crate) fn todos_panel(&self, _cx: &mut Context<Self>) -> AnyElement {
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
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_1p5()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border())
                    .bg(c::surface())
                    .px_2p5()
                    .py_1p5()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child(Icon::new(IconName::Check).xsmall().text_color(c::accent()))
                            .child(format!("AGENT PLAN ({done}/{total})")),
                    )
                    .children(thread.todos.iter().take(6).enumerate().map(|(ix, item)| {
                        let is_done = matches!(item.status.as_str(), "done" | "completed");
                        let is_active = item.status == "in_progress";
                        h_flex()
                            .id(("agent-todo", ix))
                            .gap_1p5()
                            .text_xs()
                            .text_color(if is_done {
                                c::text_placeholder()
                            } else if is_active {
                                c::text()
                            } else {
                                c::text_muted()
                            })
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
                                    .mx_1()
                                    .rounded_full()
                                    .bg(c::border_strong())
                                    .into_any_element()
                            })
                            .child(div().flex_1().truncate().child(item.text.clone()))
                    })),
            )
            .into_any_element()
    }

    /// Live `@file` and `/` slash command suggestions directly above the composer.
    pub(crate) fn composer_suggestions(&self, cx: &mut Context<Self>) -> AnyElement {
        let raw = self.composer.read(cx).value().to_string();
        let trimmed = raw.trim_start();
        if trimmed.starts_with('/') && !trimmed.contains(' ') {
            let needle = trimmed.to_ascii_lowercase();
            let cmds: [(&str, &str); 7] = [
                ("/new", "Start a new agent thread"),
                ("/diff", "Open Source Control & Git Diff"),
                ("/terminal", "Toggle docked terminal"),
                ("/search", "Open workspace search"),
                ("/colab", "Open Google Colab / Jupyter Kernel Picker"),
                ("/stop", "Stop the active agent turn"),
                ("/checkpoint", "Restore the latest agent checkpoint"),
            ];
            let matches: Vec<(&str, &str)> = cmds
                .into_iter()
                .filter(|(cmd, _)| cmd.starts_with(&needle))
                .collect();
            if matches.is_empty() {
                return div().into_any_element();
            }
            return div()
                .flex_none()
                .bg(c::bg())
                .px_6()
                .pb_1p5()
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
                        .children(matches.into_iter().enumerate().map(|(ix, (cmd, desc))| {
                            let run_cmd = cmd.to_owned();
                            h_flex()
                                .id(("slash-cmd", ix))
                                .px_2()
                                .py_1()
                                .gap_2()
                                .rounded_md()
                                .cursor_pointer()
                                .hover(|s| s.bg(c::element_hover()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.composer
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                    this.try_run_slash_command(&run_cmd, window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(c::accent())
                                        .child(cmd),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_xs()
                                        .text_color(c::text_muted())
                                        .child(desc),
                                )
                        })),
                )
                .into_any_element();
        }
        let last_token = raw.split_whitespace().last().unwrap_or_default();
        let Some(query) = last_token.strip_prefix('@') else {
            return div().into_any_element();
        };
        if !raw.ends_with(last_token) {
            return div().into_any_element();
        }
        let hits = explorer::filter_files(&self.workspace_files, query, 8);
        if hits.is_empty() {
            return div().into_any_element();
        }
        let token_len = last_token.len();
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_1p5()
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
                    .children(hits.into_iter().enumerate().map(|(ix, file)| {
                        let full = file.path.display().to_string();
                        let rel = file.rel.clone();
                        h_flex()
                            .id(("at-file", ix))
                            .px_2()
                            .py_1()
                            .gap_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.attach_context_path(full.clone());
                                let cur = this.composer.read(cx).value().to_string();
                                let next = cur
                                    .len()
                                    .checked_sub(token_len)
                                    .map(|end| cur[..end].trim_end().to_owned())
                                    .unwrap_or_default();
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
                                    .text_xs()
                                    .text_color(c::text())
                                    .child(rel),
                            )
                    })),
            )
            .into_any_element()
    }

    pub(crate) fn composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pending_context = self
            .threads
            .get(self.active)
            .map(|t| t.pending_context.clone())
            .unwrap_or_default();
        let running = self.threads.get(self.active).is_some_and(|t| t.running);
        let composer_empty =
            self.composer.read(cx).value().trim().is_empty() && pending_context.is_empty();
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
                    .when(!pending_context.is_empty(), |d| {
                        d.child(h_flex().flex_wrap().px_2().pb_1().gap_1().children(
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
                    .child(
                        h_flex()
                            .flex_wrap()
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
                            .child(if running && composer_empty {
                                Button::new("composer-stop")
                                    .danger()
                                    .small()
                                    .icon(IconName::Square)
                                    .tooltip("Stop current turn (Esc)")
                                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                            } else {
                                Button::new("send")
                                    .primary()
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .tooltip(if running { "Queue message" } else { "Send" })
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.send(window, cx)),
                                    )
                            }),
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
            .child(self.todos_panel(cx))
            .child(self.composer_suggestions(cx))
            .child(self.provider_menu(cx))
            .child(self.model_menu(cx))
            .child(self.reasoning_menu(cx))
            .child(self.composer(cx))
            .into_any_element()
    }
}
