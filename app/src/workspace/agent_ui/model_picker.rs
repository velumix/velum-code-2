//! Provider browsing is a preview until the user selects a model.
use super::*;
impl Workspace {
    pub(crate) fn toggle_model_picker(&mut self, cx: &mut Context<Self>) {
        self.model_menu = !self.model_menu;
        self.model_preview = None;
        self.usage_menu = false;
        self.skills_menu = false;
        self.thread_picker_open = false;
        self.more_menu = false;
        self.beads_hub.chat_drawer_open = false;
        if self.model_menu {
            let p = self.active_provider();
            self.ensure_catalog(p, cx);
            self.ensure_provider_quota(p, false, cx);
        }
        cx.notify();
    }
    pub(crate) fn model_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.model_menu {
            return div().into_any_element();
        }
        let active_provider = self.model_preview.unwrap_or_else(|| self.active_provider());
        let switching = active_provider != self.active_provider();
        let bead = self
            .threads
            .get(self.active)
            .and_then(|t| t.active_bead_id.as_deref());
        let current_model = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.clone())
            .unwrap_or_default();
        let efforts = if switching {
            Vec::new()
        } else {
            self.active_reasoning_efforts()
        };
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
                            this.model_preview = Some(provider);
                            this.ensure_catalog(provider, cx);
                            this.ensure_provider_quota(provider, false, cx);
                            cx.notify();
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
        let effective_selected_id = if current_model.is_empty() {
            self.active_model_id()
        } else {
            current_model.clone()
        };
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
                    let selected = !switching
                        && (model.id == effective_selected_id
                            || (effective_selected_id.is_empty() && model.is_default));
                    let show_id_badge = !model.id.is_empty()
                        && model.id != model.label
                        && !model.id.eq_ignore_ascii_case(&model.label);
                    let has_fast_tier = !model.service_tiers.is_empty();
                    let fast_label = model
                        .service_tiers
                        .first()
                        .map(|t| t.label.clone())
                        .unwrap_or_default();
                    let mut meta_parts: Vec<String> = Vec::new();
                    if !model.input_modalities.is_empty() {
                        let mods: Vec<&str> = model
                            .input_modalities
                            .iter()
                            .map(|m| match m.as_str() {
                                "image" => "Vision",
                                "audio" => "Audio",
                                "text" => "Text",
                                other => other,
                            })
                            .collect();
                        meta_parts.push(mods.join(" · "));
                    }
                    if !model.efforts.is_empty() {
                        let effort_names: Vec<String> = model
                            .efforts
                            .iter()
                            .map(|e| reasoning_label(e).to_string())
                            .collect();
                        meta_parts.push(format!("Reasoning: {}", effort_names.join(" / ")));
                    }
                    for tier in &model.service_tiers {
                        if !tier.description.is_empty() {
                            meta_parts.push(format!("{}: {}", tier.label, tier.description));
                        }
                    }
                    let meta_line = meta_parts.join("  ·  ");
                    h_flex()
                        .id(("model-choice", ix))
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .items_start()
                        .radius_control()
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c::element_selected()))
                        .when(!selected, |d| d.hover(|s| s.bg(c::element_hover())))
                        .child(
                            div().pt(px(2.)).child(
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
                            ),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_label()
                                                .when(selected, |d| d.font_medium())
                                                .text_color(c::text())
                                                .child(model.label.clone()),
                                        )
                                        .when(show_id_badge, |row| {
                                            row.child(
                                                div()
                                                    .px_1()
                                                    .rounded(px(4.))
                                                    .bg(c::element())
                                                    .font_family(MONO)
                                                    .text_caption()
                                                    .text_color(c::text_subtle())
                                                    .child(model.id.clone()),
                                            )
                                        })
                                        .when(model.is_default, |row| {
                                            row.child(
                                                div()
                                                    .px_1()
                                                    .rounded(px(4.))
                                                    .bg(c::accent().opacity(0.14))
                                                    .text_caption()
                                                    .font_medium()
                                                    .text_color(c::accent())
                                                    .child("Default"),
                                            )
                                        })
                                        .when(has_fast_tier, |row| {
                                            row.child(
                                                div()
                                                    .px_1()
                                                    .rounded(px(4.))
                                                    .bg(c::yellow().opacity(0.14))
                                                    .text_caption()
                                                    .text_color(c::yellow())
                                                    .child(fast_label.clone()),
                                            )
                                        })
                                        .when(!model.specialty.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .px_1()
                                                    .rounded(px(4.))
                                                    .bg(c::purple().opacity(0.14))
                                                    .text_caption()
                                                    .text_color(c::purple())
                                                    .child(model.specialty.clone()),
                                            )
                                        }),
                                )
                                .when(!model.description.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .text_caption()
                                            .text_color(c::text_muted())
                                            .child(model.description.clone()),
                                    )
                                })
                                .when(!meta_line.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .truncate()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child(meta_line),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if switching {
                                if let Some(model) = this
                                    .catalogs
                                    .get(&active_provider)
                                    .and_then(|c| c.models.get(ix))
                                {
                                    let options = crate::backend::RunOptions {
                                        model: model.id.clone(),
                                        reasoning: model.default_effort.clone(),
                                    };
                                    this.switch_chat_provider(active_provider, options, cx);
                                }
                            } else {
                                this.choose_model(ix, cx);
                            }
                        }))
                        .into_any_element()
                })
                .collect(),
        };

        // Previewed provider's remaining usage strip inside the picker.
        let preview_quota = self.provider_quotas.get(&active_provider);
        let preview_quota_loading = self.provider_quota_loading.contains(&active_provider);
        let preview_windows = self.effective_quota_windows(active_provider);
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let preview_usage_strip: Option<AnyElement> = if !preview_windows.is_empty() {
            let chips: Vec<AnyElement> = preview_windows
                .iter()
                .filter_map(|w| {
                    let util = w.utilization?;
                    let rem = remaining_percent(util);
                    let col = if rem <= 15 {
                        c::red()
                    } else if rem <= 35 {
                        c::yellow()
                    } else {
                        c::green()
                    };
                    let name = match w.group.as_deref() {
                        Some(g) if !g.is_empty() => format!("{g} {}", short_window_label(&w.name)),
                        _ => short_window_label(&w.name),
                    };
                    let reset = w
                        .resets_at
                        .and_then(|at| format_reset_countdown(at, now_secs))
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default();
                    Some(
                        h_flex()
                            .px_1p5()
                            .py(px(1.))
                            .gap_1()
                            .items_center()
                            .rounded(px(4.))
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
                            .child(div().size(px(5.)).rounded_full().bg(col))
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .child(format!("{name}: {rem}% left{reset}")),
                            )
                            .into_any_element(),
                    )
                })
                .collect();
            let plan = preview_quota.and_then(|q| q.plan.clone());
            Some(
                h_flex()
                    .flex_wrap()
                    .px_2p5()
                    .py_1p5()
                    .gap_1p5()
                    .items_center()
                    .bg(c::bg())
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_caption()
                            .font_semibold()
                            .text_color(c::text_subtle())
                            .child("USAGE"),
                    )
                    .when_some(plan, |row, p| {
                        row.child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(c::accent().opacity(0.14))
                                .text_caption()
                                .font_medium()
                                .text_color(c::accent())
                                .child(p),
                        )
                    })
                    .children(chips)
                    .into_any_element(),
            )
        } else if preview_quota_loading {
            Some(
                h_flex()
                    .px_2p5()
                    .py_1p5()
                    .gap_1p5()
                    .items_center()
                    .bg(c::bg())
                    .border_b_1()
                    .border_color(c::border())
                    .child(spinner("picker-usage-spin", c::accent()))
                    .child(
                        div()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .child(format!(
                                "Checking {} remaining usage…",
                                active_provider.label()
                            )),
                    )
                    .into_any_element(),
            )
        } else {
            None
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
                                    .child(match bead {
                                        Some(id) if switching => format!(
                                            "Move {id} to a new {} chat",
                                            active_provider.label()
                                        ),
                                        Some(id) => format!("{id} · Choose a model for this chat"),
                                        None if switching => {
                                            format!("Start a new {} chat", active_provider.label())
                                        }
                                        None => "Choose a provider to browse its models".into(),
                                    }),
                            )
                            .child(
                                Button::new("model-menu-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::RotateCcw)
                                    .tooltip(format!(
                                        "Refresh {} models & remaining usage",
                                        active_provider.label()
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.refresh_catalog_and_quota(active_provider, cx);
                                    })),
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
            // Live remaining usage strip for the previewed provider
            .when_some(preview_usage_strip, |c, strip| c.child(strip))
            // Scrollable model list
            .child(
                v_flex()
                    .id("model-menu-scroll")
                    .max_h(px(270.))
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5()
                    .when(switching, |list| {
                        list.child(
                            Button::new("provider-default-model")
                                .ghost()
                                .small()
                                .label(format!("Use {} default", active_provider.label()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.choose_provider(active_provider, cx)
                                })),
                        )
                    })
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
}
