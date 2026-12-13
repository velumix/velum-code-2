//! Built-in Automations & Scheduled Agent Jobs Hub (`ViewKind::Automations`):
//! global scheduler controls, cron-scheduled Kanban bot jobs, live cron preview,
//! manual Run/Stop/Pause/Auto-Run actions, and recent run history with token metrics.
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::backend::{self, AutomationAssignment, AutomationRequest, Decision};
use crate::ui::UiStyled as _;
use crate::workspace::relative_time;
use crate::{palette as c, Workspace, MONO};

impl Workspace {
    pub(crate) fn load_automations(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        if self.bots_view.is_none() {
            self.load_bots(cx);
        }
        self.auto_loading = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::automation_view(&app, AutomationRequest::List {}));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auto_loading = false;
                match res {
                    Ok(view) => {
                        this.automation_view = Some(view);
                    }
                    Err(err) => {
                        this.auto_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_automation_mutation(
        &mut self,
        request: AutomationRequest,
        ok_msg: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        self.auto_busy = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::automation_view(&app, request));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auto_busy = false;
                match res {
                    Ok(view) => {
                        this.automation_view = Some(view);
                        if let Some(msg) = ok_msg {
                            this.auto_notice = Some((msg.into(), false));
                        }
                    }
                    Err(err) => {
                        this.auto_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_scheduler_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.run_automation_mutation(
            AutomationRequest::Configure { enabled },
            Some(if enabled {
                "Automation scheduler enabled."
            } else {
                "Automation scheduler paused."
            }),
            cx,
        );
    }

    pub(crate) fn pause_automation_job(
        &mut self,
        id: String,
        paused: bool,
        cx: &mut Context<Self>,
    ) {
        self.run_automation_mutation(
            AutomationRequest::Pause { id, paused },
            Some(if paused {
                "Job paused."
            } else {
                "Job resumed."
            }),
            cx,
        );
    }

    pub(crate) fn set_automation_automatic(
        &mut self,
        id: String,
        automatic: bool,
        cx: &mut Context<Self>,
    ) {
        self.run_automation_mutation(
            AutomationRequest::SetAutomatic { id, automatic },
            Some(if automatic {
                "Automatic runs enabled."
            } else {
                "Automatic runs disabled."
            }),
            cx,
        );
    }

    pub(crate) fn run_automation_now(&mut self, id: String, cx: &mut Context<Self>) {
        self.run_automation_mutation(
            AutomationRequest::Run { id },
            Some("Triggered manual automation run."),
            cx,
        );
    }

    pub(crate) fn stop_automation_job(&mut self, id: String, cx: &mut Context<Self>) {
        self.run_automation_mutation(
            AutomationRequest::Stop { id },
            Some("Stopped run. The job keeps its schedule; use Pause to stop future runs."),
            cx,
        );
    }

    pub(crate) fn respond_automation_choice(
        &mut self,
        session_id: String,
        request_id: String,
        choice_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let Some(snapshot) = self.automation_approvals.get(&session_id) else {
            return;
        };
        let Some(request) = snapshot.requests.iter().find(|r| r.id == request_id) else {
            return;
        };
        let decision = Decision {
            generation: snapshot.generation.clone(),
            id: request.id.clone(),
            revision: request.revision,
            choice_id: Some(choice_id),
            feedback: None,
            answers: Vec::new(),
            cancel: false,
        };
        match backend::respond(&app, &session_id, decision) {
            Ok(updated) => {
                let has_live = updated.active
                    && updated
                        .requests
                        .iter()
                        .any(|r| matches!(r.status.as_str(), "pending" | "submitting"));
                if has_live {
                    self.automation_approvals.insert(session_id, updated);
                } else {
                    self.automation_approvals.remove(&session_id);
                }
                self.auto_notice = None;
            }
            Err(err) => {
                self.auto_notice = Some((err, true));
            }
        }
        cx.notify();
    }

    pub(crate) fn preview_automation_cron(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let cron = self.auto_cron_input.read(cx).value().trim().to_owned();
        let tz = {
            let v = self.auto_tz_input.read(cx).value().trim().to_owned();
            if v.is_empty() {
                "UTC".into()
            } else {
                v
            }
        };
        if cron.is_empty() {
            self.auto_notice = Some(("Enter a 5-field cron expression first.".into(), true));
            cx.notify();
            return;
        }
        match backend::automation_preview(&app, &cron, &tz) {
            Ok(times) => {
                self.auto_cron_preview = times;
                self.auto_notice = None;
            }
            Err(err) => {
                self.auto_cron_preview.clear();
                self.auto_notice = Some((err, true));
            }
        }
        cx.notify();
    }

    pub(crate) fn create_scheduled_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let title = self.auto_title_input.read(cx).value().trim().to_owned();
        let description = self.auto_desc_input.read(cx).value().trim().to_owned();
        let cron = self.auto_cron_input.read(cx).value().trim().to_owned();
        let timezone = {
            let v = self.auto_tz_input.read(cx).value().trim().to_owned();
            if v.is_empty() {
                "UTC".into()
            } else {
                v
            }
        };
        let bot_id = self
            .auto_selected_bot
            .clone()
            .or_else(|| {
                self.bots_view
                    .as_ref()
                    .and_then(|v| v.profiles.first().map(|b| b.id.clone()))
            })
            .unwrap_or_default();

        if title.is_empty() {
            self.auto_notice = Some(("Enter a title for the scheduled job.".into(), true));
            cx.notify();
            return;
        }
        if cron.is_empty() {
            self.auto_notice = Some((
                "Enter a 5-field cron schedule (e.g. 0 9 * * *).".into(),
                true,
            ));
            cx.notify();
            return;
        }
        if bot_id.is_empty() {
            self.auto_notice = Some((
                "Create or select a Bot profile in the Bots panel first.".into(),
                true,
            ));
            cx.notify();
            return;
        }

        let workspace = self.workspace_path();
        let assignment = AutomationAssignment {
            bot_id,
            cron,
            timezone,
            automatic: true,
        };
        self.auto_busy = true;
        self.auto_notice = Some(("Scheduling job…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = backend::kanban_create_scheduled(
                &app,
                &workspace,
                &title,
                &description,
                assignment,
            );
            let _ = tx.send(res);
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.auto_busy = false;
                    match res {
                        Ok(board) => {
                            this.board = Some(board);
                            this.auto_title_input
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.auto_desc_input
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.auto_create_open = false;
                            this.auto_cron_preview.clear();
                            this.auto_notice =
                                Some(("Scheduled automation job created.".into(), false));
                            this.load_automations(cx);
                        }
                        Err(err) => {
                            this.auto_notice = Some((err, true));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(crate) fn automations_badge(&self) -> Option<String> {
        let count = self
            .automation_view
            .as_ref()
            .map_or(0, |v| v.snapshot.jobs.len());
        (count > 0).then(|| count.to_string())
    }

    pub(crate) fn automations_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = self.automation_view.clone();
        let scheduler_enabled = view.as_ref().is_none_or(|v| v.snapshot.enabled);
        let scheduler_alive = view.as_ref().is_none_or(|v| v.scheduler_alive);
        let jobs = view
            .as_ref()
            .map(|v| v.snapshot.jobs.clone())
            .unwrap_or_default();
        let runs = view
            .as_ref()
            .map(|v| v.snapshot.runs.clone())
            .unwrap_or_default();
        let warning = view.as_ref().and_then(|v| v.warning.clone());
        let bots = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default();
        let active_bot = self
            .auto_selected_bot
            .clone()
            .or_else(|| bots.first().map(|b| b.id.clone()));
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let header = h_flex()
            .h(px(44.))
            .flex_none()
            .px_4()
            .gap_2()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .items_center()
            .child(
                Icon::new(IconName::Settings2)
                    .small()
                    .text_color(c::accent()),
            )
            .child(
                div()
                    .text_body()
                    .font_semibold()
                    .text_color(c::text())
                    .child("Automations"),
            )
            .child(
                h_flex()
                    .px_2()
                    .py_0p5()
                    .gap_1()
                    .rounded_full()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .items_center()
                    .child(div().size(px(6.)).rounded_full().bg(
                        if scheduler_enabled && scheduler_alive {
                            c::green()
                        } else if scheduler_enabled {
                            c::red()
                        } else {
                            c::yellow()
                        },
                    ))
                    .child(
                        div()
                            .text_meta()
                            .text_color(if scheduler_enabled && scheduler_alive {
                                c::green()
                            } else if scheduler_enabled {
                                c::red()
                            } else {
                                c::yellow()
                            })
                            .child(if !scheduler_enabled {
                                "Scheduler Paused"
                            } else if scheduler_alive {
                                "Scheduler Active"
                            } else {
                                "Scheduler Stalled"
                            }),
                    ),
            )
            .child(div().flex_1())
            .child(
                Button::new("auto-toggle-global")
                    .ghost()
                    .xsmall()
                    .disabled(self.auto_busy)
                    .label(if scheduler_enabled {
                        "Pause All"
                    } else {
                        "Resume All"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_scheduler_enabled(!scheduler_enabled, cx);
                    })),
            )
            .child(
                Button::new("auto-new-job")
                    .primary()
                    .xsmall()
                    .icon(IconName::Plus)
                    .label(if self.auto_create_open {
                        "Close Form"
                    } else {
                        "New Job"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.auto_create_open = !this.auto_create_open;
                        if this.auto_create_open && this.bots_view.is_none() {
                            this.load_bots(cx);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("auto-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .label(if self.auto_loading {
                        "Loading…"
                    } else {
                        "Refresh"
                    })
                    .disabled(self.auto_loading)
                    .on_click(cx.listener(|this, _, _, cx| this.load_automations(cx))),
            );

        let mut body = v_flex()
            .id("automations-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .gap_3();

        if let Some((msg, is_err)) = self.auto_notice.clone() {
            body = body.child(
                h_flex()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if is_err { c::red() } else { c::green() })
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .text_color(if is_err { c::red() } else { c::green() })
                            .child(msg),
                    )
                    .child(
                        Button::new("auto-notice-dismiss")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.auto_notice = None;
                                cx.notify();
                            })),
                    ),
            );
        }

        if let Some(warn) = warning {
            body = body.child(
                div()
                    .p_2p5()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::yellow())
                    .text_meta()
                    .text_color(c::yellow())
                    .child(warn),
            );
        }

        // Standalone Routines & 1-Click Blueprints (Hermes-style scheduled tasks
        // with persistent cross-run Notepads & Team Room / Gateway delivery).
        if let Some(app) = self.app_handle() {
            let rtn_snap = backend::routines_snapshot(&app);
            let running_ids = backend::routines_running_ids(&app);
            let blueprints: Vec<_> = backend::market_catalog(&app)
                .into_iter()
                .filter(|item| item.kind == backend::MarketKind::Routine)
                .collect();
            let expanded_note = self.routine_expanded_notepad.clone();

            let mut rtn_card = v_flex()
                .p_3()
                .gap_2p5()
                .radius_surface()
                .bg(c::surface())
                .border_1()
                .border_color(c::border())
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            v_flex()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_label()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .child(format!(
                                            "Routines ({}) · Persistent Notepad & Delivery",
                                            rtn_snap.routines.len()
                                        )),
                                )
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(if rtn_snap.enabled && !rtn_snap.scheduler_alive {
                                            "Standalone scheduled workspace routines — scheduler stalled, restart Velum if runs stop firing."
                                        } else {
                                            "Standalone scheduled workspace routines — no Kanban card required. Each run carries forward a persistent notepad."
                                        }),
                                ),
                        )
                        .child(
                            Button::new("rtn-toggle-global")
                                .ghost()
                                .xsmall()
                                .label(if rtn_snap.enabled {
                                    "Pause All"
                                } else {
                                    "Resume All"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(app) = this.app_handle() {
                                        let enabled =
                                            !backend::routines_snapshot(&app).enabled;
                                        match backend::routines_set_enabled(&app, enabled) {
                                            Ok(_) => {
                                                this.auto_notice = Some((
                                                    if enabled {
                                                        "Routine scheduler resumed.".into()
                                                    } else {
                                                        "Routine scheduler paused.".into()
                                                    },
                                                    false,
                                                ));
                                            }
                                            Err(e) => {
                                                this.auto_notice = Some((e, true));
                                            }
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .when_some(rtn_snap.warning.clone(), |card, warn| {
                    card.child(
                        div()
                            .p_2()
                            .radius_control()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::yellow())
                            .text_meta()
                            .text_color(c::yellow())
                            .child(warn),
                    )
                })
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1p5()
                        .items_center()
                        .child(
                            div()
                                .text_caption()
                                .text_color(c::text_subtle())
                                .child("1-Click Blueprints:"),
                        )
                        .children(blueprints.into_iter().enumerate().map(|(bi, bp)| {
                            let bp_id = bp.id.clone();
                            let label = if bp.installed {
                                format!("✓ {}", bp.name)
                            } else {
                                format!("+ {}", bp.name)
                            };
                            Button::new(("rtn-bp", bi))
                                .xsmall()
                                .ghost()
                                .label(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.install_market_item(bp_id.clone(), cx);
                                }))
                        })),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .w(px(190.))
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .px_1p5()
                                .child(Textarea::new(&self.routine_name_input).appearance(false)),
                        )
                        .child(
                            div()
                                .w(px(140.))
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .px_1p5()
                                .font_family(MONO)
                                .child(Textarea::new(&self.routine_cron_input).appearance(false)),
                        )
                        .child(
                            div()
                                .w(px(170.))
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .px_1p5()
                                .child(Textarea::new(&self.routine_tz_input).appearance(false)),
                        )
                        .child(
                            Button::new("rtn-auto-approve")
                                .ghost()
                                .xsmall()
                                .label(if self.routine_auto_approve {
                                    "Auto-approve: On"
                                } else {
                                    "Auto-approve: Off"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.routine_auto_approve = !this.routine_auto_approve;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .px_1p5()
                                .child(Textarea::new(&self.routine_prompt_input).appearance(false)),
                        )
                        .child(
                            Button::new("rtn-create-btn")
                                .primary()
                                .small()
                                .label("Add Routine")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let Some(app) = this.app_handle() else {
                                        return;
                                    };
                                    let name = this.routine_name_input.read(cx).value().trim().to_string();
                                    let cron_raw = this.routine_cron_input.read(cx).value().trim().to_string();
                                    let cron = if cron_raw.is_empty() {
                                        "0 9 * * 1-5".into()
                                    } else {
                                        cron_raw
                                    };
                                    let prompt = this.routine_prompt_input.read(cx).value().trim().to_string();
                                    let timezone = {
                                        let tz =
                                            this.routine_tz_input.read(cx).value().trim().to_string();
                                        if tz.is_empty() { "UTC".into() } else { tz }
                                    };
                                    let res = backend::save_routine(
                                        &app,
                                        backend::Routine {
                                            name,
                                            cron,
                                            timezone,
                                            auto_approve: this.routine_auto_approve,
                                            prompt,
                                            workspace: this.workspace_path(),
                                            provider: this.provider,
                                            ..Default::default()
                                        },
                                    );
                                    match res {
                                        Ok(saved) => {
                                            this.routine_name_input.update(cx, |s, cx| s.set_value("", window, cx));
                                            this.routine_cron_input.update(cx, |s, cx| s.set_value("", window, cx));
                                            this.routine_prompt_input.update(cx, |s, cx| s.set_value("", window, cx));
                                            this.auto_notice = Some((
                                                format!("Created routine '{}' ({}).", saved.name, saved.cron),
                                                false,
                                            ));
                                        }
                                        Err(e) => {
                                            this.auto_notice = Some((e, true));
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                );

            for (ri, r) in rtn_snap.routines.iter().enumerate() {
                let is_running = running_ids.iter().any(|id| id == &r.id);
                let r_id_run = r.id.clone();
                let r_id_stop = r.id.clone();
                let r_id_tog = r.id.clone();
                let r_id_note = r.id.clone();
                let r_id_del = r.id.clone();
                let next_enabled = !r.enabled;
                let note_open = expanded_note.as_deref() == Some(r.id.as_str());
                let next_str = r
                    .next_run_at
                    .map(|ts| format_next_run_countdown(ts.max(0) as u64, now_secs))
                    .unwrap_or_else(|| "paused".into());
                let mut row = v_flex()
                    .p_2p5()
                    .gap_1p5()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(if is_running { c::accent() } else { c::border() })
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_label()
                                                    .font_semibold()
                                                    .text_color(c::text())
                                                    .child(r.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .font_family(MONO)
                                                    .text_caption()
                                                    .text_color(c::accent())
                                                    .child(format!(
                                                        "{} ({}){}",
                                                        r.cron,
                                                        r.timezone,
                                                        if r.auto_approve {
                                                            " · auto-approve"
                                                        } else {
                                                            ""
                                                        }
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_caption()
                                                    .text_color(if is_running {
                                                        c::green()
                                                    } else {
                                                        c::text_subtle()
                                                    })
                                                    .child(if is_running {
                                                        "Running now…".to_string()
                                                    } else {
                                                        format!(
                                                            "Next: {next_str} · {} runs",
                                                            r.run_count
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child(div().text_meta().text_color(c::text_muted()).child(
                                        if r.description.is_empty() {
                                            r.prompt.chars().take(120).collect::<String>()
                                        } else {
                                            r.description.clone()
                                        },
                                    )),
                            )
                            .child(
                                Button::new(("rtn-run", ri))
                                    .primary()
                                    .xsmall()
                                    .disabled(is_running)
                                    .label(if is_running { "Running…" } else { "Run Now" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(app) = this.app_handle() {
                                            match backend::run_routine_now(&app, &r_id_run) {
                                                Ok(_) => {
                                                    this.auto_notice = Some((
                                                        "Routine started in background.".into(),
                                                        false,
                                                    ));
                                                }
                                                Err(e) => {
                                                    this.auto_notice = Some((e, true));
                                                }
                                            }
                                            cx.notify();
                                        }
                                    })),
                            )
                            .when(is_running, |row| {
                                row.child(
                                    Button::new(("rtn-stop", ri))
                                        .danger()
                                        .xsmall()
                                        .label("Stop")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(app) = this.app_handle() {
                                                match backend::stop_routine(&app, &r_id_stop) {
                                                    Ok(_) => {
                                                        this.auto_notice = Some((
                                                            "Routine stop requested.".into(),
                                                            false,
                                                        ));
                                                    }
                                                    Err(e) => {
                                                        this.auto_notice = Some((e, true));
                                                    }
                                                }
                                            }
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new(("rtn-toggle", ri))
                                    .ghost()
                                    .xsmall()
                                    .label(if r.enabled { "Pause" } else { "Resume" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(app) = this.app_handle() {
                                            match backend::toggle_routine(
                                                &app,
                                                &r_id_tog,
                                                next_enabled,
                                            ) {
                                                Ok(_) => {
                                                    this.auto_notice = None;
                                                }
                                                Err(e) => {
                                                    this.auto_notice = Some((e, true));
                                                }
                                            }
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("rtn-note", ri))
                                    .ghost()
                                    .xsmall()
                                    .label(if note_open { "Hide Notepad" } else { "Notepad" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.routine_expanded_notepad.as_deref()
                                            == Some(r_id_note.as_str())
                                        {
                                            this.routine_expanded_notepad = None;
                                        } else {
                                            this.routine_expanded_notepad = Some(r_id_note.clone());
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(("rtn-del", ri))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(app) = this.app_handle() {
                                            match backend::delete_routine(&app, &r_id_del) {
                                                Ok(_) => {
                                                    this.auto_notice =
                                                        Some(("Routine deleted.".into(), false));
                                                }
                                                Err(e) => {
                                                    this.auto_notice = Some((e, true));
                                                }
                                            }
                                            cx.notify();
                                        }
                                    })),
                            ),
                    );
                if note_open {
                    row = row.child(
                        div()
                            .p_2()
                            .radius_control()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
                            .font_family(MONO)
                            .text_caption()
                            .text_color(c::text_muted())
                            .child(if r.notepad.trim().is_empty() {
                                "Notepad empty — the agent can persist cross-run state here using <routine-notepad> or `routine_notepad`.".to_string()
                            } else {
                                r.notepad.clone()
                            }),
                    );
                }
                rtn_card = rtn_card.child(row);
            }

            if !rtn_snap.runs.is_empty() {
                rtn_card = rtn_card.child(
                    v_flex()
                        .pt_1()
                        .gap_1()
                        .child(
                            div()
                                .text_caption()
                                .font_semibold()
                                .text_color(c::text_subtle())
                                .child("Recent Routine Runs"),
                        )
                        .children(rtn_snap.runs.iter().take(5).map(|run| {
                            h_flex()
                                .gap_2()
                                .text_caption()
                                .child(
                                    div()
                                        .text_color(if run.status == "completed" {
                                            c::green()
                                        } else {
                                            c::red()
                                        })
                                        .child(format!("[{}]", run.status)),
                                )
                                .child(
                                    div()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .child(run.routine_name.clone()),
                                )
                                .child(div().flex_1().min_w_0().text_color(c::text_muted()).child(
                                    format!(
                                            "{} ({:.1}s)",
                                            run.summary
                                                .lines()
                                                .next()
                                                .unwrap_or("")
                                                .chars()
                                                .take(90)
                                                .collect::<String>(),
                                            run.elapsed_ms as f64 / 1000.0
                                        ),
                                ))
                        })),
                );
            }
            body = body.child(rtn_card);
        }

        if self.auto_create_open {
            let presets = [
                ("Every 30m", "*/30 * * * *"),
                ("Hourly", "0 * * * *"),
                ("Daily 9am", "0 9 * * *"),
                ("Weekdays 9am", "0 9 * * 1-5"),
            ];
            body = body.child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::accent())
                    .child(
                        div()
                            .text_meta()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child("NEW SCHEDULED AGENT JOB"),
                    )
                    .child(Textarea::new(&self.auto_title_input).appearance(true))
                    .child(
                        div()
                            .min_h(px(72.))
                            .child(Textarea::new(&self.auto_desc_input).appearance(true)),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .child(Textarea::new(&self.auto_cron_input).appearance(true)),
                            )
                            .child(
                                div()
                                    .w(px(160.))
                                    .child(Textarea::new(&self.auto_tz_input).appearance(true)),
                            )
                            .child(
                                Button::new("auto-preview-cron")
                                    .ghost()
                                    .small()
                                    .label("Preview")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preview_automation_cron(cx);
                                    })),
                            ),
                    )
                    .child(h_flex().flex_wrap().gap_1().children(
                        presets.into_iter().enumerate().map(|(ix, (lbl, expr))| {
                            Button::new(("auto-preset", ix))
                                .ghost()
                                .xsmall()
                                .label(lbl)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.auto_cron_input
                                        .update(cx, |s, cx| s.set_value(expr, window, cx));
                                    this.preview_automation_cron(cx);
                                }))
                        }),
                    ))
                    .when(!self.auto_cron_preview.is_empty(), |d| {
                        let summary = self
                            .auto_cron_preview
                            .iter()
                            .map(|&ts| format_next_run_countdown(ts, now_secs))
                            .collect::<Vec<_>>()
                            .join("  ·  ");
                        d.child(
                            div()
                                .text_meta()
                                .font_family(MONO)
                                .text_color(c::accent())
                                .child(format!("Upcoming runs: {summary}")),
                        )
                    })
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child("Assigned Bot:"),
                            )
                            .when(bots.is_empty(), |r| {
                                r.child(
                                    div()
                                        .text_meta()
                                        .text_color(c::yellow())
                                        .child("No bots found — create one in the Bots panel."),
                                )
                            })
                            .children(bots.iter().enumerate().map(|(ix, bot)| {
                                let bid = bot.id.clone();
                                let selected = active_bot.as_deref() == Some(bid.as_str());
                                let btn = Button::new(("auto-bot", ix))
                                    .xsmall()
                                    .label(bot.name.clone());
                                let btn = if selected { btn.primary() } else { btn.ghost() };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.auto_selected_bot = Some(bid.clone());
                                    cx.notify();
                                }))
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("auto-create-submit")
                                    .primary()
                                    .small()
                                    .disabled(self.auto_busy)
                                    .label("Create Scheduled Job")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.create_scheduled_job(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("auto-create-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.auto_create_open = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        // Scheduled Jobs section.
        body = body.child(
            div()
                .text_meta()
                .font_semibold()
                .text_color(c::text_muted())
                .child(format!("SCHEDULED JOBS ({})", jobs.len())),
        );
        if jobs.is_empty() {
            body = body.child(
                div()
                    .p_3()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .text_meta()
                    .text_color(c::text_muted())
                    .child("No scheduled automation jobs yet. Click New Job above to schedule a recurring bot task on this workspace."),
            );
        } else {
            body = body.children(jobs.into_iter().enumerate().map(|(ix, job)| {
                let id_run = job.id.clone();
                let id_stop = job.id.clone();
                let id_pause = job.id.clone();
                let id_auto = job.id.clone();
                let is_running = job.status == "running";
                let is_paused = job.paused;
                let is_auto = job.assignment.automatic;
                let is_complete = job.status == "complete";
                let is_waiting = job.status == "waiting";
                let is_approval = job.status == "approval";
                let is_blocked = job.status == "blocked";
                let (st_label, st_color) = if is_running {
                    ("Running", c::accent())
                } else if is_complete {
                    ("Done / Review", c::text_muted())
                } else if is_blocked || !job.last_error.is_empty() {
                    ("Error", c::red())
                } else if is_paused {
                    ("Paused", c::yellow())
                } else if is_waiting {
                    ("Waiting", c::yellow())
                } else if is_approval {
                    ("Manual", c::text_muted())
                } else {
                    ("Scheduled", c::green())
                };
                let bot_label = bots
                    .iter()
                    .find(|b| b.id == job.assignment.bot_id)
                    .map(|b| b.name.clone())
                    .unwrap_or_else(|| job.assignment.bot_id.clone());
                let next_text = if is_complete {
                    "Completed".into()
                } else if is_paused {
                    "Paused".into()
                } else if is_waiting {
                    "Blocked by prerequisites".into()
                } else if !is_auto {
                    "Manual only".into()
                } else if job.next_run > 0 {
                    format!(
                        "Next: {}",
                        format_next_run_countdown(job.next_run, now_secs)
                    )
                } else {
                    "Manual only".into()
                };

                v_flex()
                    .id(("auto-job", ix))
                    .p_2p5()
                    .gap_1p5()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if is_running { c::accent() } else { c::border() })
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_body()
                                    .font_medium()
                                    .text_color(c::text())
                                    .child(job.title),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::border())
                                    .text_meta()
                                    .text_color(st_color)
                                    .child(st_label),
                            )
                            .when(is_running, |r| {
                                r.child(
                                    Button::new(("auto-job-stop", ix))
                                        .danger()
                                        .xsmall()
                                        .disabled(self.auto_busy)
                                        .label("Stop")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.stop_automation_job(id_stop.clone(), cx);
                                        })),
                                )
                            })
                            .when(!is_running, |r| {
                                r.child(
                                    Button::new(("auto-job-run", ix))
                                        .primary()
                                        .xsmall()
                                        .disabled(self.auto_busy)
                                        .label("Run Now")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.run_automation_now(id_run.clone(), cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new(("auto-job-pause", ix))
                                    .ghost()
                                    .xsmall()
                                    .disabled(self.auto_busy)
                                    .label(if is_paused { "Resume" } else { "Pause" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pause_automation_job(id_pause.clone(), !is_paused, cx);
                                    })),
                            )
                            .child(
                                Button::new(("auto-job-auto", ix))
                                    .ghost()
                                    .xsmall()
                                    .disabled(self.auto_busy)
                                    .label(if is_auto { "Auto: On" } else { "Auto: Off" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_automation_automatic(
                                            id_auto.clone(),
                                            !is_auto,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .items_center()
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(c::element())
                                    .font_family(MONO)
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(format!(
                                        "{} ({})",
                                        job.assignment.cron, job.assignment.timezone
                                    )),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(format!(
                                        "Bot: {} · {} · {} run(s) today",
                                        bot_label, next_text, job.day_runs
                                    )),
                            ),
                    )
                    .when(!job.last_error.is_empty(), |d| {
                        d.child(div().text_meta().text_color(c::red()).child(job.last_error))
                    })
            }));
        }

        // Run History section.
        body = body.child(
            div()
                .pt_2()
                .text_meta()
                .font_semibold()
                .text_color(c::text_muted())
                .child(format!("RECENT RUN HISTORY ({})", runs.len())),
        );
        if runs.is_empty() {
            body = body.child(
                div()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child("No automation runs recorded yet."),
            );
        } else {
            // Show active ("running") runs first, then newest runs first so
            // live runs and pending approvals are never hidden behind older history.
            let mut ordered_runs = runs;
            ordered_runs.reverse();
            ordered_runs.sort_by_key(|r| if r.status == "running" { 0u8 } else { 1u8 });
            body =
                body.children(
                    ordered_runs
                        .into_iter()
                        .take(25)
                        .enumerate()
                        .map(|(ix, run)| {
                            let st_color = match run.status.as_str() {
                                "completed" | "done" | "ok" => c::green(),
                                "running" => c::accent(),
                                "failed" | "error" => c::red(),
                                _ => c::yellow(),
                            };
                            let tok_label = match (run.input_tokens, run.output_tokens) {
                                (Some(i), Some(o)) => format!(" · {i} in / {o} out tok"),
                                (None, Some(o)) => format!(" · {o} out tok"),
                                _ => String::new(),
                            };
                            let summary_text = if !run.output.trim().is_empty() {
                                run.output.trim().chars().take(200).collect::<String>()
                            } else {
                                run.detail.clone()
                            };
                            let pending_requests: Vec<_> = self
                                .automation_approvals
                                .get(&run.session_id)
                                .map(|snap| {
                                    snap.requests
                                        .iter()
                                        .filter(|r| {
                                            matches!(r.status.as_str(), "pending" | "submitting")
                                        })
                                        .cloned()
                                        .collect()
                                })
                                .unwrap_or_default();
                            let run_session_id = run.session_id.clone();
                            v_flex()
                                .id(("auto-run", ix))
                                .p_2()
                                .gap_1()
                                .radius_control()
                                .bg(c::surface())
                                .border_1()
                                .border_color(if !pending_requests.is_empty() {
                                    c::yellow()
                                } else {
                                    c::border()
                                })
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .flex_wrap()
                                        .child(
                                            div()
                                                .text_meta()
                                                .font_medium()
                                                .text_color(c::text())
                                                .child(run.task),
                                        )
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_full()
                                                .bg(c::bg())
                                                .text_meta()
                                                .text_color(st_color)
                                                .child(run.status),
                                        )
                                        .child(div().flex_1())
                                        .child(
                                            div().text_meta().text_color(c::text_subtle()).child(
                                                format!(
                                                    "{} ({}) · {}{tok_label}",
                                                    run.bot_name,
                                                    run.provider.label(),
                                                    relative_time(run.started_at)
                                                ),
                                            ),
                                        ),
                                )
                                .when(!summary_text.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_muted())
                                            .child(summary_text),
                                    )
                                })
                                .when(!pending_requests.is_empty(), |d| {
                                    d.children(pending_requests.into_iter().enumerate().map(
                                        |(ri, req)| {
                                            let req_id = req.id.clone();
                                            let sid = run_session_id.clone();
                                            v_flex()
                                                .mt_1()
                                                .p_2()
                                                .gap_1p5()
                                                .radius_control()
                                                .bg(c::bg())
                                                .border_1()
                                                .border_color(c::yellow())
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .font_semibold()
                                                        .text_color(c::yellow())
                                                        .child(req.title.clone()),
                                                )
                                                .when(!req.details.is_empty(), |card| {
                                                    card.child(
                                                        div()
                                                            .font_family(MONO)
                                                            .text_meta()
                                                            .text_color(c::text_muted())
                                                            .child(
                                                                req.details
                                                                    .chars()
                                                                    .take(400)
                                                                    .collect::<String>(),
                                                            ),
                                                    )
                                                })
                                                .child(if req.status != "pending" {
                                                    div()
                                                        .text_meta()
                                                        .text_color(c::text_subtle())
                                                        .child("Waiting for confirmation…")
                                                        .into_any_element()
                                                } else {
                                                    h_flex()
                                        .gap_1p5()
                                        .flex_wrap()
                                        .children(req.choices.iter().enumerate().map(
                                            |(ci, choice)| {
                                                let c_id = choice.id.clone();
                                                let r_id = req_id.clone();
                                                let s_id = sid.clone();
                                                let btn = Button::new((
                                                    "auto-req-choice",
                                                    ix * 1000 + ri * 100 + ci,
                                                ))
                                                .xsmall()
                                                .label(choice.label.clone());
                                                let btn = if choice.rule.is_none()
                                                    && matches!(
                                                        choice.scope.as_str(),
                                                        "once" | "turn"
                                                    )
                                                    && choice.decision.starts_with("approved")
                                                {
                                                    btn.primary()
                                                } else {
                                                    btn
                                                };
                                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                                    this.respond_automation_choice(
                                                        s_id.clone(),
                                                        r_id.clone(),
                                                        c_id.clone(),
                                                        cx,
                                                    );
                                                }))
                                            },
                                        ))
                                        .into_any_element()
                                                })
                                        },
                                    ))
                                })
                        }),
                );
        }

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(body)
            .into_any_element()
    }
}

fn format_next_run_countdown(target_unix: u64, now_unix: u64) -> String {
    if target_unix <= now_unix {
        return "due now".into();
    }
    let delta = target_unix - now_unix;
    if delta < 60 {
        format!("in {delta}s")
    } else if delta < 3600 {
        format!("in {}m", delta / 60)
    } else if delta < 86400 {
        format!("in {}h {}m", delta / 3600, (delta % 3600) / 60)
    } else {
        format!("in {}d {}h", delta / 86400, (delta % 86400) / 3600)
    }
}
