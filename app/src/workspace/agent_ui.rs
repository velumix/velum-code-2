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
use crate::motion;
use crate::palette as c;
use crate::sample::Entry;
use crate::status_monitor::{format_duration_compact, format_elapsed_live, ModelPhase};
use crate::ui::UiStyled as _;
use crate::workspace::{
    dot, format_tokens, icon_button, menu_note, pill, pulse_dot, reasoning_description,
    reasoning_label, request_button, spinner,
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

impl Workspace {
    pub(crate) fn agent_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.threads.get(self.active);
        let title = thread
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Velum Code".into());
        let running = thread.is_some_and(|t| t.running);
        let has_reply = thread.is_some_and(|t| {
            t.entries
                .iter()
                .any(|e| matches!(e, crate::sample::Entry::Assistant(s) if !s.trim().is_empty()))
        });
        let has_prompt = thread.is_some_and(|t| {
            t.entries
                .iter()
                .any(|e| matches!(e, crate::sample::Entry::User(s) if !s.trim().is_empty()))
        });
        let running_badge = thread.filter(|t| t.running).map(|t| {
            (
                t.monitor.phase,
                t.monitor.compact_label(),
                phase_color(t.monitor.phase),
            )
        });
        let queued = thread.map_or(0, |t| t.queue.items.len());
        let queue_paused = thread.is_some_and(|t| t.queue.paused);
        let usage_badge = thread.and_then(|t| {
            let used = t.context_used?;
            let prefix = if t.context_estimated { "~" } else { "" };
            let (label, color) = match t.context_window {
                Some(win) if win > 0 => {
                    let pct = (used as f64 / win as f64) * 100.0;
                    let color = if pct >= 90.0 {
                        c::red()
                    } else if pct >= 75.0 {
                        c::yellow()
                    } else {
                        c::text_subtle()
                    };
                    (
                        format!("{prefix}{} / {}", format_tokens(used), format_tokens(win)),
                        color,
                    )
                }
                _ => (
                    format!("{prefix}{} tok", format_tokens(used)),
                    c::text_subtle(),
                ),
            };
            Some((label, color))
        });
        let rate_limit_badge = thread.and_then(|t| {
            let hottest = t
                .rate_limits
                .iter()
                .filter_map(|w| w.utilization.map(|u| (w, u)))
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            if hottest.1 < 0.80 {
                return None;
            }
            let pct = (hottest.1 * 100.0).round() as u64;
            let color = if hottest.1 >= 0.95 {
                c::red()
            } else {
                c::yellow()
            };
            let name = if hottest.0.name.is_empty() {
                "Limit".to_owned()
            } else {
                hottest.0.name.clone()
            };
            Some((format!("{name} {pct}%"), color))
        });
        h_flex()
            .row_tall()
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
                    .text_body()
                    .font_medium()
                    .child(title),
            )
            .when_some(usage_badge, |d, (label, color)| {
                d.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .radius_control()
                        .bg(c::surface())
                        .text_meta()
                        .text_color(color)
                        .child(label),
                )
            })
            .when_some(rate_limit_badge, |d, (label, color)| {
                d.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(c::element())
                        .text_xs()
                        .font_semibold()
                        .text_color(color)
                        .child(label),
                )
            })
            .when(queued > 0, |d| {
                d.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .radius_control()
                        .bg(c::element())
                        .text_meta()
                        .text_color(c::yellow())
                        .child(if queue_paused {
                            format!("+{queued} paused")
                        } else {
                            format!("+{queued} queued")
                        }),
                )
            })
            .when_some(running_badge, |d, (phase, label, color)| {
                d.child(
                    h_flex()
                        .gap_1p5()
                        .px_1p5()
                        .py_0p5()
                        .radius_control()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .text_meta()
                        .text_color(color)
                        .child(phase_indicator("toolbar-working", phase))
                        .child(div().font_family(MONO).child(label)),
                )
            })
            .when(!running && has_reply, |d| {
                d.child(
                    icon_button(
                        "agent-copy-reply",
                        IconName::Copy,
                        "Copy last assistant reply",
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.copy_last_reply(cx))),
                )
            })
            .when(!running && has_prompt, |d| {
                d.child(
                    Button::new("agent-regenerate")
                        .ghost()
                        .xsmall()
                        .icon(KitIcon::RotateCcw)
                        .tooltip("Regenerate last turn")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.regenerate_last_turn(window, cx);
                        })),
                )
            })
            .when(running, |d| {
                d.child(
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
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .id("skills-menu-scroll")
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_lg()
                    .children(rows),
            )
            .into_any_element()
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
                    .radius_control()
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
                            c::text_subtle()
                        }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_body()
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
                                    .text_meta()
                                    .text_color(c::text_subtle())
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
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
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
                                .child(
                                    div()
                                        .text_body()
                                        .text_color(c::text())
                                        .child(model.label.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_subtle())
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
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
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
                        .radius_control()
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
                                c::text_subtle()
                            }),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_body()
                                        .text_color(c::text())
                                        .child(reasoning_label(&effort)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_subtle())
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
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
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
                    .into_any_element()
            })
            .collect();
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
                        v_flex()
                            .id("todos-list-scroll")
                            .gap_1()
                            .when(expanded && total > 8, |list| {
                                list.max_h(px(200.)).overflow_y_scroll()
                            })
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
                .px_6()
                .pb_1p5()
                .flex()
                .justify_center()
                .child(
                    h_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .px_2p5()
                        .py_1()
                        .gap_2()
                        .radius_surface()
                        .border_1()
                        .border_color(c::border())
                        .bg(c::surface())
                        .text_meta()
                        .child(phase_indicator("monitor-done-icon", monitor.phase))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(c::text_muted())
                                .child(summary),
                        )
                        .child(
                            div()
                                .id("monitor-summary-dismiss")
                                .px_1()
                                .py_0p5()
                                .radius_control()
                                .cursor_pointer()
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(t) = this.threads.get_mut(this.active) {
                                        t.monitor.dismissed = true;
                                    }
                                    cx.notify();
                                }))
                                .child(Icon::new(KitIcon::X).xsmall()),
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
        let phase = monitor.phase;
        let badge = phase.badge();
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
            .px_6()
            .pb_1p5()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .radius_surface()
                    .border_1()
                    .border_color(color.opacity(0.45))
                    .bg(c::elevated())
                    .overflow_hidden()
                    .child(motion::sweep_line("status-monitor-sweep", color))
                    .child(
                        v_flex()
                            .id("status-monitor-header")
                            .px_2p5()
                            .py_1p5()
                            .gap_1()
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(t) = this.threads.get_mut(this.active) {
                                    t.monitor.expanded = !t.monitor.expanded;
                                }
                                cx.notify();
                            }))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(phase_indicator("monitor-live-icon", phase))
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .radius_control()
                                            .bg(c::element())
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(color)
                                            .child(badge),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_meta()
                                            .font_medium()
                                            .text_color(c::text())
                                            .child(headline),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .radius_control()
                                            .bg(c::element())
                                            .font_family(MONO)
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(color)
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
                            .when_some(subline, |card, line| {
                                card.child(
                                    div()
                                        .pl(px(20.))
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(line),
                                )
                            }),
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
                                        .text_color(c::text_muted())
                                        .child(Icon::new(IconName::Cpu).xsmall().text_color(color))
                                        .child(div().flex_1().truncate().child(model_line)),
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

    /// Live `@file` and `/` slash command suggestions directly above the composer.
    pub(crate) fn composer_suggestions(&self, cx: &mut Context<Self>) -> AnyElement {
        let raw = self.composer.read(cx).value().to_string();
        let trimmed = raw.trim_start();
        if trimmed.starts_with('/') && !trimmed.contains(' ') {
            let needle = trimmed.to_ascii_lowercase();
            let cmds: [(&str, &str); 8] = [
                ("/new", "Start a new agent thread"),
                ("/diff", "Open Source Control & Git Diff"),
                ("/terminal", "Toggle docked terminal"),
                ("/search", "Open workspace search"),
                ("/colab", "Open Built-in Google Colab Hub"),
                ("/kernel", "Select Notebook Kernel (Google Colab / Jupyter)"),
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
                    })),
            )
            .into_any_element()
    }

    pub(crate) fn composer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_3()
            .pt_1()
            .flex()
            .justify_center()
            .child({
                let card = v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .radius_surface()
                    .border_1()
                    .border_color(if composer_focused {
                        c::border_focused()
                    } else {
                        c::border_strong()
                    })
                    .bg(c::elevated())
                    .shadow_lg()
                    .child(
                        div()
                            .px_1()
                            .pt_1()
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                if event.keystroke.modifiers.control
                                    && !event.keystroke.modifiers.alt
                                    && !event.keystroke.modifiers.shift
                                    && event.keystroke.key.eq_ignore_ascii_case("v")
                                    && this.attach_clipboard_media(cx)
                                {
                                    cx.stop_propagation();
                                }
                            }))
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
                                    .row_compact()
                                    .rounded_full()
                                    .bg(c::element())
                                    .text_meta()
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
                            .child(pill("paste-clip", IconName::Copy, "Paste image").on_click(
                                cx.listener(|this, _, _, cx| {
                                    if !this.attach_clipboard_media(cx) {
                                        this.notifications.push(crate::Notification {
                                            tab: None,
                                            text: "No image or file on clipboard to attach.".into(),
                                            error: false,
                                        });
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child({
                                let yolo = self.active_yolo();
                                h_flex()
                                    .id("approval-mode")
                                    .gap_1()
                                    .px_2()
                                    .row_compact()
                                    .radius_control()
                                    .text_meta()
                                    .cursor_pointer()
                                    .text_color(if yolo { c::yellow() } else { c::text_muted() })
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Settings2).xsmall())
                                    .child(if yolo {
                                        "Auto-approve tools"
                                    } else {
                                        "Ask before tools"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_approval_mode(!yolo, cx);
                                    }))
                            })
                            .child(
                                h_flex()
                                    .id("skills-picker")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color({
                                        let count = self
                                            .threads
                                            .get(self.active)
                                            .map_or(0, |t| t.skill_ids.len());
                                        if count > 0 {
                                            c::accent()
                                        } else if self.skills_menu {
                                            c::text()
                                        } else {
                                            c::text_muted()
                                        }
                                    })
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::BookOpen).xsmall())
                                    .child({
                                        let count = self
                                            .threads
                                            .get(self.active)
                                            .map_or(0, |t| t.skill_ids.len());
                                        if count > 0 {
                                            format!("Skills ({count})")
                                        } else {
                                            "Skills".into()
                                        }
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.skills_menu = !this.skills_menu;
                                        this.provider_menu = false;
                                        this.model_menu = false;
                                        this.reasoning_menu = false;
                                        if this.skills_menu {
                                            this.load_velum_skills(cx);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .id("provider")
                                    .gap_1()
                                    .px_2()
                                    .row_compact()
                                    .radius_control()
                                    .text_meta()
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
                                        this.skills_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                h_flex()
                                    .id("model")
                                    .gap_1()
                                    .px_2()
                                    .row_compact()
                                    .radius_control()
                                    .text_meta()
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
                                        this.skills_menu = false;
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
                                        .row_compact()
                                        .radius_control()
                                        .text_meta()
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

    /// Shown in place of an empty transcript: what the agent is connected to
    /// and a few starting prompts that fill the composer.
    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        const STARTERS: [(&str, &str); 4] = [
            ("Explain this codebase", "Give me a tour of this codebase: its layout, main modules and how they fit together."),
            ("Find and fix a bug", "Look for a bug in the open file, explain it, and propose a fix."),
            ("Write tests", "Write tests for the code in the open file."),
            ("Review my changes", "Review my uncommitted changes for bugs and anything that could be simpler."),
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
        v_flex()
            .id("agent-welcome")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .bg(c::bg())
            .items_center()
            .justify_center()
            .px_6()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_2xl()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("What should we work on?"),
                            )
                            .child(
                                div()
                                    .text_body()
                                    .text_color(c::text_muted())
                                    .child(if folder.is_empty() {
                                        "Ask the agent to read, change or run anything in your workspace.".to_string()
                                    } else {
                                        format!("Ask the agent to read, change or run anything in {folder}.")
                                    }),
                            ),
                    )
                    .child(
                        h_flex().flex_wrap().gap_2().children(STARTERS.iter().enumerate().map(
                            |(ix, (label, prompt))| {
                                let prompt = *prompt;
                                h_flex()
                                    .id(("welcome-starter", ix))
                                    .gap_1p5()
                                    .px_3()
                                    .row()
                                    .radius_control()
                                    .border_1()
                                    .border_color(c::border())
                                    .bg(c::elevated())
                                    .text_label()
                                    .text_color(c::text_muted())
                                    .cursor_pointer()
                                    .hover(|s| {
                                        s.border_color(c::border_focused()).text_color(c::text())
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.composer.update(cx, |s, cx| {
                                            s.set_value(prompt, window, cx);
                                            s.focus(window, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(
                                        Icon::new(IconName::ArrowRight)
                                            .xsmall()
                                            .text_color(c::text_accent()),
                                    )
                                    .child(*label)
                            },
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
            .child(self.skills_menu(cx))
            .child(self.provider_menu(cx))
            .child(self.model_menu(cx))
            .child(self.reasoning_menu(cx))
            .child(self.composer(window, cx))
            .into_any_element()
    }
}
