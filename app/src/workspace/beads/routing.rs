//! Shared routing controls for interactive beads and autonomous workers.
use super::*;
use crate::backend::{Provider, RunOptions};
use crate::workspace::ToastKind;

impl Workspace {
    pub(super) fn pin_chat_task(
        &mut self,
        id: &str,
        claim: bool,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let ws = self.workspace_path();
        let agent = self.active_beads_agent();
        if !self.threads.get(self.active).is_some_and(|t| {
            t.session.is_some() && crate::workspace::same_workspace(&t.workspace, &ws)
        }) {
            self.toast(
                "Open a chat in this workspace before pinning a bead.",
                ToastKind::Error,
                cx,
            );
            return None;
        }
        if claim {
            if let Err(err) = backend::beads_claim(&ws, id, &agent) {
                self.toast(err, ToastKind::Error, cx);
                self.refresh_beads_hub(cx);
                return None;
            }
        }
        if let Err(err) = backend::beads_pin_hook(&ws, &agent, id, Some("polecat"), None) {
            self.toast(err, ToastKind::Error, cx);
            self.refresh_beads_hub(cx);
            return None;
        }
        self.threads[self.active].active_bead_id = Some(id.to_owned());
        self.refresh_beads_hub(cx);
        Some(agent)
    }

    pub(super) fn bead_route_bar(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let provider = self.active_provider();
        let model = self.model_label();
        let label = format!("{} · {model}", provider.label());
        let active_bead = self.active_bead_info();
        let detail = match &active_bead {
            Some(bead) => format!("{} · {label}", bead.id),
            None => label,
        };
        let enf = self.beads_hub.policy.config.enforcement;
        let (pill_label, pill_color) = if active_bead.is_some() {
            (Some("BEAD LOCKED".to_owned()), c::green())
        } else if enf.is_mandatory() {
            let color = match enf {
                backend::BeadsEnforcementMode::Strict => c::red(),
                _ => c::yellow(),
            };
            (
                Some(format!("NO BEAD · {}", enf.label().to_uppercase())),
                color,
            )
        } else {
            (None, c::text_muted())
        };
        h_flex()
            .w_full()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .child(Icon::new(IconName::Cpu).xsmall().text_color(c::accent()))
            .child(
                div()
                    .text_caption()
                    .text_color(c::text_muted())
                    .child("Chat"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_label()
                    .font_medium()
                    .text_color(c::text())
                    .child(detail),
            )
            .when_some(pill_label, |row, pill| {
                row.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(pill_color.opacity(0.14))
                        .border_1()
                        .border_color(pill_color.opacity(0.45))
                        .font_family(MONO)
                        .text_meta()
                        .text_color(pill_color)
                        .child(pill),
                )
            })
            .child(
                Button::new(id)
                    .ghost()
                    .xsmall()
                    .label("Change model")
                    .icon(IconName::ChevronDown)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.view != ViewKind::Chat {
                            this.agent_dock_open = true;
                        }
                        this.toggle_model_picker(cx);
                    })),
            )
    }

    fn route_convoy(&mut self, provider: Provider, options: RunOptions, cx: &mut Context<Self>) {
        let id = provider.command();
        if let Some(run) = self
            .beads_hub
            .convoy_run
            .as_ref()
            .filter(|r| matches!(r.status.as_str(), "running" | "paused" | "stopping"))
        {
            let Some(app) = self.app_handle() else {
                return;
            };
            match velum_code_lib::convoy_runner::set_worker_model(
                &app,
                &self.workspace_path(),
                &run.run_id,
                id,
                options.clone(),
            ) {
                Ok(view) => self.beads_hub.convoy_run = Some(view),
                Err(err) => {
                    self.toast(err, ToastKind::Error, cx);
                    return;
                }
            }
        }
        self.beads_hub.convoy_preview = None;
        self.beads_hub.convoy_provider = id;
        self.beads_hub.convoy_options = options;
        cx.notify();
    }

    pub(super) fn convoy_provider_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = &self.beads_hub;
        let active = hub
            .convoy_run
            .as_ref()
            .filter(|r| matches!(r.status.as_str(), "running" | "paused" | "stopping"));
        let (selected, options) = active
            .map(|r| (r.provider.as_str(), &r.options))
            .unwrap_or((hub.convoy_provider, &hub.convoy_options));
        let model = if options.model.is_empty() {
            "Default model"
        } else {
            options.model.as_str()
        };
        let name = Provider::ALL
            .into_iter()
            .find(|p| p.command() == selected)
            .map(|p| p.label())
            .unwrap_or(selected);
        let mut choices = vec![];
        for provider in Provider::ALL {
            if self
                .provider_list
                .as_ref()
                .is_some_and(|list| !list.iter().any(|p| p.id == provider && p.installed))
                && provider.command() != selected
            {
                continue;
            }
            let current = provider.command() == selected;
            choices.push(
                Button::new(SharedString::from(format!(
                    "convoy-prov-{}",
                    provider.command()
                )))
                .xsmall()
                .map(|b| if current { b.primary() } else { b.ghost() })
                .label(provider.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let open = this.beads_hub.convoy_preview != Some(provider);
                    this.beads_hub.convoy_preview = open.then_some(provider);
                    if open {
                        this.ensure_catalog(provider, cx);
                    }
                    cx.notify();
                })),
            );
        }
        v_flex()
            .w_full()
            .gap_1p5()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_caption()
                            .text_color(c::text_muted())
                            .child(format!("Next workers · {name} · {model}")),
                    )
                    .child(
                        Button::new("convoy-match-chat")
                            .xsmall()
                            .label("Use chat model")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let options = this
                                    .threads
                                    .get(this.active)
                                    .map(|t| t.options.clone())
                                    .unwrap_or_else(|| this.options.clone());
                                this.route_convoy(this.active_provider(), options, cx);
                            })),
                    ),
            )
            .child(h_flex().flex_wrap().gap_1().children(choices))
            .when_some(hub.convoy_preview, |card, provider| {
                let mut models = v_flex()
                    .id("convoy-models")
                    .w_full()
                    .max_h(px(164.))
                    .overflow_y_scroll()
                    .gap_1()
                    .p_1()
                    .rounded_md()
                    .bg(c::bg())
                    .child(
                        Button::new("convoy-provider-default")
                            .small()
                            .ghost()
                            .label(format!("Use {} default", provider.label()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.route_convoy(provider, RunOptions::default(), cx)
                            })),
                    );
                match self.catalogs.get(&provider) {
                    Some(catalog) if !catalog.models.is_empty() => {
                        for (index, model) in catalog.models.iter().enumerate() {
                            let choice = RunOptions {
                                model: model.id.clone(),
                                reasoning: model.default_effort.clone(),
                            };
                            let current =
                                provider.command() == selected && options.model == model.id;
                            models = models.child(
                                h_flex()
                                    .id(("convoy-model", index))
                                    .w_full()
                                    .gap_1p5()
                                    .p_1p5()
                                    .rounded_md()
                                    .when(current, |d| d.bg(c::element_selected()))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(
                                        Icon::new(if current {
                                            IconName::Check
                                        } else {
                                            IconName::Cpu
                                        })
                                        .xsmall()
                                        .text_color(c::accent()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_label()
                                            .text_color(c::text())
                                            .child(model.label.clone()),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.route_convoy(provider, choice.clone(), cx)
                                    })),
                            );
                        }
                    }
                    _ => {
                        models = models.child(
                            div()
                                .p_1()
                                .text_caption()
                                .text_color(c::text_muted())
                                .child(if self.catalog_loading.contains(&provider) {
                                    "Loading models…"
                                } else {
                                    "No additional models reported."
                                }),
                        );
                    }
                }
                card.child(motion::fade_in(
                    ("convoy-model-in", provider as usize),
                    models,
                ))
            })
    }
}
