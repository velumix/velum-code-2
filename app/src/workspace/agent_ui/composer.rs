//! Message input, context attachments and turn controls.
use super::*;

impl Workspace {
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
            .px_3()
            .pb_2p5()
            .pt_1()
            .flex()
            .justify_center()
            .child({
                let focus_accent = live_color.unwrap_or_else(c::accent);
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(if composer_focused || live_color.is_some() {
                        focus_accent.opacity(0.55)
                    } else {
                        c::border()
                    })
                    .bg(c::elevated())
                    .child(self.message_input(cx))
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
                                let full_path = path.clone();
                                h_flex()
                                    .id(("context-chip", ix))
                                    .min_w_0()
                                    .max_w(px(240.))
                                    .gap_1()
                                    .px_1p5()
                                    .row_compact()
                                    .rounded_full()
                                    .bg(c::element())
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .tooltip(move |window, cx| {
                                        gpui_component::tooltip::Tooltip::new(format!(
                                            "{full_path} — click to remove"
                                        ))
                                        .build(window, cx)
                                    })
                                    .child(Icon::new(IconName::FileText).xsmall())
                                    .child(div().min_w_0().truncate().child(name))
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
                    .child(self.composer_footer(running, composer_empty, cx))
            })
    }

    fn message_input(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let paste_target = cx.entity().clone();
        div()
            .px_3()
            .pt_2()
            .pb_1()
            // The popups own Up/Down, Enter/Tab and Esc while
            // they are open, before the textarea sees them.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let raw = this.composer.read(cx).value().to_string();
                let len = this.suggestion_len(&raw);
                if len == 0 {
                    // Esc leaves queue-edit mode before it
                    // reaches the global stop-turn binding.
                    if this.queue_edit.is_some()
                        && event.keystroke.key.eq_ignore_ascii_case("escape")
                    {
                        this.queue_edit = None;
                        this.composer
                            .update(cx, |s, cx| s.set_value("", window, cx));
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
                } else if (key.eq_ignore_ascii_case("tab") || key.eq_ignore_ascii_case("enter"))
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
            }))
            .child(
                Textarea::new(&self.composer)
                    .appearance(false)
                    // Just paste: an image or copied file on the
                    // clipboard attaches to the message instead of
                    // inserting nothing; `true` consumes the paste,
                    // plain text falls through to normal insertion.
                    .on_paste(move |item, _, cx| {
                        paste_target.update(cx, |this, cx| this.attach_clipboard_item(item, cx))
                    }),
            )
    }

    fn composer_footer(
        &self,
        running: bool,
        composer_empty: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Occupancy chip for the footer; shows window occupancy or estimated tokens.
        let context_meter = self.threads.get(self.active).and_then(|t| {
            let used = t.context_used?;
            Some((
                used,
                t.context_window.filter(|w| *w > 0),
                t.context_estimated,
            ))
        });
        let yolo = self.active_yolo();
        let skill_count = self
            .threads
            .get(self.active)
            .map_or(0, |t| t.skill_ids.len());
        let tools = h_flex()
            .flex_none()
            .gap_0p5()
            .items_center()
            // Compact icon cluster: attach, paste image, skills, beads, approval policy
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
                        this.usage_menu = false;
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
                let label = if ready_count > 0 {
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
            );

        h_flex()
            .flex_wrap()
            .w_full()
            .min_w_0()
            .px_2()
            .pb_2()
            .pt_0p5()
            .gap_1()
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(160.))
                    .gap_1()
                    .items_center()
                    .child(tools)
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(14.))
                            .flex_none()
                            .bg(c::border().opacity(0.6)),
                    )
                    .child(self.composer_model_selector(cx)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .when_some(context_meter, |row, (used, window_opt, estimated)| {
                        let prefix = if estimated { "~" } else { "" };
                        let (label, color, tip) = match window_opt {
                            Some(window) => {
                                let util = (used as f64 / window as f64).clamp(0.0, 1.0);
                                let rem = remaining_percent(util);
                                let color = if rem <= 10 {
                                    c::red()
                                } else if rem <= 25 {
                                    c::yellow()
                                } else {
                                    c::text_subtle()
                                };
                                (
                                    format!("{prefix}{rem}%"),
                                    color,
                                    format!(
                                        "Context window: {prefix}{} / {} tokens ({rem}% remaining)",
                                        format_tokens(used),
                                        format_tokens(window)
                                    ),
                                )
                            }
                            None => (
                                format!("{prefix}{}", format_tokens(used)),
                                c::text_subtle(),
                                format!(
                                    "Estimated context: {prefix}{} tokens",
                                    format_tokens(used)
                                ),
                            ),
                        };
                        row.child(
                            div()
                                .id("context-meter")
                                .px_1()
                                .rounded_sm()
                                .font_family(MONO)
                                .text_caption()
                                .text_color(color)
                                .tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(tip.clone())
                                        .build(window, cx)
                                })
                                .child(label),
                        )
                    })
                    .when(
                        running && !composer_empty && self.queue_edit.is_none(),
                        |el| {
                            el.child(
                                div()
                                    .id("composer-steer")
                                    .h(px(26.))
                                    .px_2()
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
                        },
                    )
                    .child(self.composer_action(running, composer_empty, cx)),
            )
    }

    fn composer_model_selector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let provider_label = self.active_provider().label();
        let model_label = self.model_label();
        let has_efforts = !self.active_reasoning_efforts().is_empty();
        let effort_label = has_efforts
            .then(|| self.active_reasoning())
            .filter(|e| !e.is_empty())
            .map(|e| reasoning_label(&e));
        let shown_model = if model_label == "Default model" {
            provider_label.to_owned()
        } else {
            model_label.clone()
        };
        let model_id = self.active_model_id();
        let model_tip = if !model_id.is_empty() && !model_id.eq_ignore_ascii_case(&model_label) {
            format!(
                "{provider_label} · {shown_model} ({model_id}) — change provider, model, or effort"
            )
        } else {
            format!("{provider_label} · {shown_model} — change provider, model, or effort")
        };
        h_flex()
            .id("model-selector")
            .min_w_0()
            .flex_1()
            .max_w(px(290.))
            .h(px(28.))
            .px_2()
            .gap_1p5()
            .items_center()
            .rounded(px(8.))
            .when(self.model_menu, |el| el.bg(c::element_selected()))
            .cursor_pointer()
            .hover(|s| s.bg(c::element_hover()))
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(model_tip.clone()).build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_model_picker(cx);
            }))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_meta()
                    .font_semibold()
                    .text_color(c::text_muted())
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
    }

    fn composer_action(
        &self,
        running: bool,
        composer_empty: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if running && composer_empty && self.queue_edit.is_none() {
            motion::fade_in(
                "stop-in",
                div()
                    .id("composer-stop")
                    .size(px(32.))
                    .flex_none()
                    .rounded_full()
                    .bg(c::text())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Stop current turn (Esc)")
                            .build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                    .child(Icon::new(IconName::Square).xsmall().text_color(c::bg())),
            )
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
            motion::fade_in(
                "send-in",
                div()
                    .id("send")
                    .size(px(32.))
                    .flex_none()
                    .rounded_full()
                    .bg(if active_send {
                        c::accent()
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
                    .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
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
                    ),
            )
            .into_any_element()
        }
    }
}
