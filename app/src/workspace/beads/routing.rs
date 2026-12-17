//! Shared routing controls, handoff popover, and agent handoff actions for
//! interactive beads and autonomous workers.
use super::*;
use crate::backend::{Provider, RunOptions};
use crate::workspace::ToastKind;

#[derive(Clone, Debug)]
pub(crate) struct BeadsHandoffDraft {
    pub bead_id: String,
    pub bead_title: String,
    pub from_agent: Option<String>,
    pub to_agent: String,
    pub to_role: Option<String>,
    /// Preserved prior note when opened without `&mut Window` (e.g. from Dashboard).
    pub fallback_note: String,
    /// `true` when opened inside the Chat Beads Drawer, `false` for Beads Hub.
    pub open_in_chat: bool,
}

#[derive(Clone, Debug)]
struct HandoffTargetOption {
    id: &'static str,
    agent: String,
    role: Option<String>,
    label: String,
}

pub(super) fn provider_from_agent_id(raw: &str) -> Option<Provider> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "muse" => Some(Provider::Muse),
        "codex" => Some(Provider::Codex),
        "claude" => Some(Provider::Claude),
        "hermes" => Some(Provider::Hermes),
        "antigravity" | "agy" => Some(Provider::Antigravity),
        "bonsai" | "bonsai-fast" => Some(Provider::Bonsai),
        "opencode" => Some(Provider::OpenCode),
        "subq" => Some(Provider::SubQ),
        "mimo" | "mimo-code" => Some(Provider::MiMo),
        "sillytavern" => Some(Provider::SillyTavern),
        _ => None,
    }
}

pub(super) fn canonical_agent_id_str(raw: &str) -> String {
    if let Some(provider) = provider_from_agent_id(raw) {
        backend::beads_canonical_agent_id(provider, None)
    } else {
        raw.trim().to_ascii_lowercase()
    }
}

pub(super) fn provider_display_label(raw: &str) -> String {
    if let Some(provider) = provider_from_agent_id(raw) {
        provider.label().to_string()
    } else {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            "Auto".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

impl Workspace {
    pub(super) fn bead_title_and_note_from_snapshot(
        &self,
        bead_id: &str,
        from_agent: Option<&str>,
    ) -> (String, Option<String>, String) {
        let snap = self.beads_hub.snapshot.as_ref();
        let bead = snap.and_then(|s| s["beads"].as_array()).and_then(|arr| {
            arr.iter()
                .find(|b| b["id"].as_str() == Some(bead_id))
        });
        let title = bead
            .and_then(|b| b["title"].as_str())
            .unwrap_or(bead_id)
            .to_string();
        let inferred_from = from_agent
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                bead.and_then(|b| b["assignee"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .or_else(|| {
                snap.and_then(|s| s["hooks"].as_array()).and_then(|hooks| {
                    hooks
                        .iter()
                        .find(|h| h["bead_id"].as_str() == Some(bead_id))
                        .and_then(|h| h["agent"].as_str())
                        .map(str::to_string)
                })
            });
        let hook_note = snap
            .and_then(|s| s["hooks"].as_array())
            .and_then(|hooks| {
                hooks
                    .iter()
                    .find(|h| h["bead_id"].as_str() == Some(bead_id))
                    .and_then(|h| h["handoff_note"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .or_else(|| {
                bead.and_then(|b| b["handoffs"].as_array())
                    .and_then(|hs| hs.last())
                    .and_then(|h| h["note"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        (title, inferred_from, hook_note)
    }

    fn handoff_target_options(&self) -> Vec<HandoffTargetOption> {
        let cfg = &self.beads_hub.policy.config;
        let orch = canonical_agent_id_str(&cfg.orchestrator_provider);
        let work = canonical_agent_id_str(&cfg.workhorse_provider);
        let spec = canonical_agent_id_str(&cfg.specialist_provider);

        let mut opts = vec![
            HandoffTargetOption {
                id: "orch",
                agent: orch.clone(),
                role: Some("orchestrator".to_string()),
                label: format!("Orchestrator ({})", provider_display_label(&orch)),
            },
            HandoffTargetOption {
                id: "work",
                agent: work.clone(),
                role: Some("workhorse".to_string()),
                label: format!("Workhorse ({})", provider_display_label(&work)),
            },
            HandoffTargetOption {
                id: "spec",
                agent: spec.clone(),
                role: Some("specialist".to_string()),
                label: format!("Specialist ({})", provider_display_label(&spec)),
            },
        ];

        for provider in Provider::ALL {
            if self
                .provider_list
                .as_ref()
                .is_some_and(|list| !list.iter().any(|p| p.id == provider && p.installed))
            {
                continue;
            }
            let agent = backend::beads_canonical_agent_id(provider, None);
            if opts.iter().any(|o| o.agent.eq_ignore_ascii_case(&agent)) {
                continue;
            }
            opts.push(HandoffTargetOption {
                id: provider.command(),
                agent,
                role: None,
                label: provider.label().to_string(),
            });
        }
        opts
    }

    fn default_handoff_target(&self, from_agent: Option<&str>) -> (String, Option<String>) {
        let from_norm = from_agent.map(canonical_agent_id_str).unwrap_or_default();
        let opts = self.handoff_target_options();
        if let Some(pick) = opts
            .iter()
            .find(|o| !from_norm.is_empty() && !o.agent.eq_ignore_ascii_case(&from_norm))
        {
            return (pick.agent.clone(), pick.role.clone());
        }
        opts.first()
            .map(|o| (o.agent.clone(), o.role.clone()))
            .unwrap_or_else(|| {
                (
                    canonical_agent_id_str(&self.beads_hub.policy.config.specialist_provider),
                    Some("specialist".to_string()),
                )
            })
    }

    pub(super) fn prepare_handoff_draft(
        &self,
        bead_id: String,
        from_agent: Option<String>,
        open_in_chat: bool,
        override_note: Option<String>,
    ) -> (BeadsHandoffDraft, String) {
        let (bead_title, inferred_from, existing_note) =
            self.bead_title_and_note_from_snapshot(&bead_id, from_agent.as_deref());
        let (to_agent, to_role) = self.default_handoff_target(inferred_from.as_deref());
        let note = override_note.unwrap_or(existing_note);
        let draft = BeadsHandoffDraft {
            bead_id,
            bead_title,
            from_agent: inferred_from,
            to_agent,
            to_role,
            fallback_note: note.clone(),
            open_in_chat,
        };
        (draft, note)
    }

    pub(super) fn open_beads_handoff_in_window(
        &mut self,
        bead_id: String,
        from_agent: Option<String>,
        open_in_chat: bool,
        override_note: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.beads_hub.snapshot.is_none() {
            self.refresh_beads_hub(cx);
        }
        let (draft, note) =
            self.prepare_handoff_draft(bead_id, from_agent, open_in_chat, override_note);
        self.beads_hub.handoff_note_input.update(cx, |s, cx| {
            s.set_value(note, window, cx);
            s.focus(window, cx);
        });
        if open_in_chat {
            self.beads_hub.chat_drawer_open = true;
            self.beads_hub.chat_drawer_gen = self.beads_hub.chat_drawer_gen.wrapping_add(1);
            self.skills_menu = false;
            self.model_menu = false;
            self.usage_menu = false;
            self.thread_picker_open = false;
            self.more_menu = false;
        }
        self.beads_hub.handoff_draft = Some(draft);
        cx.notify();
    }

    pub(super) fn close_beads_handoff(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.beads_hub.handoff_draft = None;
        if let Some(win) = window {
            self.beads_hub
                .handoff_note_input
                .update(cx, |s, cx| s.set_value("", win, cx));
        }
        cx.notify();
    }

    fn resolve_handoff_note(&self, draft: &BeadsHandoffDraft, cx: &Context<Self>) -> String {
        let typed = self
            .beads_hub
            .handoff_note_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if typed.is_empty() {
            draft.fallback_note.trim().to_string()
        } else {
            typed
        }
    }

    pub(super) fn submit_beads_handoff(
        &mut self,
        open_chat: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.beads_hub.handoff_draft.clone() else {
            return;
        };
        let note = self.resolve_handoff_note(&draft, cx);
        self.execute_beads_handoff(
            draft.bead_id,
            draft.bead_title,
            draft.from_agent,
            draft.to_agent,
            draft.to_role,
            note,
            open_chat,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_beads_handoff(
        &mut self,
        bead_id: String,
        bead_title: String,
        from_agent: Option<String>,
        to_agent: String,
        to_role: Option<String>,
        handoff_note: String,
        open_chat: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            self.toast(
                "Wait for the agent backend to connect.",
                ToastKind::Info,
                cx,
            );
            return;
        };
        let ws = self.workspace_path();
        let to_norm = canonical_agent_id_str(&to_agent);
        if to_norm.is_empty() {
            self.toast("Select a handoff target agent first.", ToastKind::Error, cx);
            return;
        }
        let reason = if open_chat {
            "manual_handoff"
        } else {
            "queue_handoff"
        };
        if let Err(err) = backend::beads_handoff(
            &app,
            &ws,
            &bead_id,
            from_agent.as_deref(),
            &to_norm,
            to_role.as_deref(),
            &handoff_note,
            reason,
            open_chat,
            true,
        ) {
            self.beads_notify(err, true, cx);
            return;
        }

        self.beads_hub.handoff_draft = None;
        if let Some(win) = window {
            self.beads_hub
                .handoff_note_input
                .update(cx, |s, cx| s.set_value("", win, cx));
        }

        for thread in &mut self.threads {
            if thread.active_bead_id.as_deref() == Some(bead_id.as_str())
                && crate::workspace::same_workspace(&thread.workspace, &ws)
            {
                thread.active_bead_id = None;
            }
        }

        let target_label = provider_display_label(&to_norm);
        if open_chat {
            self.beads_hub.chat_drawer_open = false;
            if let Some(provider) = provider_from_agent_id(&to_norm) {
                let installed = !self
                    .provider_list
                    .as_ref()
                    .is_some_and(|list| list.iter().any(|p| p.id == provider && !p.installed));
                if installed {
                    self.open_handed_off_chat_thread(
                        provider,
                        bead_id,
                        bead_title,
                        from_agent,
                        handoff_note,
                        cx,
                    );
                    return;
                }
            }
            self.refresh_beads_hub(cx);
            self.beads_notify(
                format!("Handed off `{bead_id}` → `{target_label}` (pinned & mail sent)."),
                false,
                cx,
            );
        } else {
            self.refresh_beads_hub(cx);
            self.toast(
                format!("Queued `{bead_id}` for `{target_label}` (mail sent)."),
                ToastKind::Success,
                cx,
            );
            self.beads_notify(
                format!("Handed off `{bead_id}` to `{target_label}` queue (mail sent)."),
                false,
                cx,
            );
        }
    }

    pub(super) fn escalate_bead(
        &mut self,
        bead_id: String,
        from_agent: Option<String>,
        note: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            self.toast(
                "Wait for the agent backend to connect.",
                ToastKind::Info,
                cx,
            );
            return;
        };
        let ws = self.workspace_path();
        if let Err(err) =
            backend::beads_escalate(&app, &ws, &bead_id, from_agent.as_deref(), &note)
        {
            self.beads_notify(err, true, cx);
            return;
        }
        self.beads_hub.handoff_draft = None;
        if let Some(win) = window {
            self.beads_hub
                .handoff_note_input
                .update(cx, |s, cx| s.set_value("", win, cx));
        }
        for thread in &mut self.threads {
            if thread.active_bead_id.as_deref() == Some(bead_id.as_str())
                && crate::workspace::same_workspace(&thread.workspace, &ws)
            {
                thread.active_bead_id = None;
            }
        }
        let spec_label = provider_display_label(&self.beads_hub.policy.config.specialist_provider);
        self.refresh_beads_hub(cx);
        self.toast(
            format!("Escalated `{bead_id}` → {spec_label}."),
            ToastKind::Success,
            cx,
        );
        self.beads_notify(
            format!("Escalated `{bead_id}` → {spec_label}."),
            false,
            cx,
        );
    }

    pub(super) fn release_bead(
        &mut self,
        bead_id: String,
        agent: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            self.toast(
                "Wait for the agent backend to connect.",
                ToastKind::Info,
                cx,
            );
            return;
        };
        let ws = self.workspace_path();
        if let Err(err) = backend::beads_release(&app, &ws, &bead_id, &agent) {
            self.beads_notify(err, true, cx);
            return;
        }
        self.beads_hub.handoff_draft = None;
        if let Some(win) = window {
            self.beads_hub
                .handoff_note_input
                .update(cx, |s, cx| s.set_value("", win, cx));
        }
        for thread in &mut self.threads {
            if thread.active_bead_id.as_deref() == Some(bead_id.as_str())
                && crate::workspace::same_workspace(&thread.workspace, &ws)
            {
                thread.active_bead_id = None;
            }
        }
        self.refresh_beads_hub(cx);
        self.toast(
            format!("Released `{bead_id}` back to Open queue."),
            ToastKind::Info,
            cx,
        );
        self.beads_notify(
            format!("Released `{bead_id}` back to Open queue."),
            false,
            cx,
        );
    }

    pub(super) fn ack_beads_mail(&mut self, mail_id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let ws = self.workspace_path();
        match backend::beads_ack_mail(&app, &ws, &mail_id) {
            Ok(_) => {
                self.refresh_beads_hub(cx);
                self.toast("Acknowledged Beads mail.", ToastKind::Info, cx);
            }
            Err(err) => self.beads_notify(err, true, cx),
        }
    }

    /// Handles `/handoff [@target] [note]` from the Chat composer.
    pub(crate) fn beads_slash_handoff(
        &mut self,
        rest: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = self.active_bead_info() else {
            self.toast(
                "No active bead pinned to this chat. Pick one from the Beads queue first.",
                ToastKind::Info,
                cx,
            );
            self.open_chat_beads_drawer_tab(ChatBeadsTab::Queue, Some(window), cx);
            return;
        };
        let from_agent = self.active_beads_agent();
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            self.open_beads_handoff_in_window(
                info.id,
                Some(from_agent),
                true,
                None,
                window,
                cx,
            );
            return;
        }

        let (first, tail) = match trimmed.split_once(char::is_whitespace) {
            Some((f, t)) => (f.trim(), t.trim()),
            None => (trimmed, ""),
        };

        let lowered = first.trim_start_matches('@').to_ascii_lowercase();
        if (first.starts_with('@') && matches!(lowered.as_str(), "release" | "open"))
            || lowered == "release"
        {
            self.release_bead(info.id, from_agent, Some(window), cx);
            return;
        }
        if lowered == "escalate" {
            self.escalate_bead(
                info.id,
                Some(from_agent),
                tail.to_string(),
                Some(window),
                cx,
            );
            return;
        }

        let cfg = self.beads_hub.policy.config.clone();
        let resolved_target: Option<(String, Option<String>)> = match lowered.as_str() {
            "orchestrator" | "orch" | "mayor" => Some((
                canonical_agent_id_str(&cfg.orchestrator_provider),
                Some("orchestrator".to_string()),
            )),
            "workhorse" | "work" | "polecat" => Some((
                canonical_agent_id_str(&cfg.workhorse_provider),
                Some("workhorse".to_string()),
            )),
            "specialist" | "spec" | "architect" => Some((
                canonical_agent_id_str(&cfg.specialist_provider),
                Some("specialist".to_string()),
            )),
            other if first.starts_with('@') && !other.is_empty() => {
                Some((canonical_agent_id_str(other), None))
            }
            other if provider_from_agent_id(other).is_some() => {
                Some((canonical_agent_id_str(other), None))
            }
            _ => None,
        };

        if let Some((target_agent, target_role)) = resolved_target {
            let note = if tail.is_empty() {
                let (_, _, existing) =
                    self.bead_title_and_note_from_snapshot(&info.id, Some(&from_agent));
                existing
            } else {
                tail.to_string()
            };
            self.execute_beads_handoff(
                info.id,
                info.title,
                Some(from_agent),
                target_agent,
                target_role,
                note,
                true,
                Some(window),
                cx,
            );
        } else {
            self.open_beads_handoff_in_window(
                info.id,
                Some(from_agent),
                true,
                Some(trimmed.to_string()),
                window,
                cx,
            );
        }
    }

    /// Unified Handoff Popover / Card rendered in Beads Hub or Chat Beads Drawer.
    pub(super) fn beads_handoff_card(
        &self,
        scope: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(draft) = self.beads_hub.handoff_draft.clone() else {
            return div().into_any_element();
        };
        let primary = c::accent();
        let spec_label = provider_display_label(&self.beads_hub.policy.config.specialist_provider);
        let target_label = provider_display_label(&draft.to_agent);
        let targets = self.handoff_target_options();
        let from_display = draft
            .from_agent
            .as_deref()
            .map(provider_display_label)
            .unwrap_or_else(|| "Unassigned".to_string());
        let typed_empty = self
            .beads_hub
            .handoff_note_input
            .read(cx)
            .value()
            .trim()
            .is_empty();
        let show_fallback_hint = typed_empty && !draft.fallback_note.trim().is_empty();

        let esc_bead = draft.bead_id.clone();
        let esc_from = draft.from_agent.clone();
        let rel_bead = draft.bead_id.clone();
        let rel_agent = draft
            .from_agent
            .clone()
            .unwrap_or_else(|| self.active_beads_agent());

        v_flex()
            .id(SharedString::from(format!("{scope}-handoff-card")))
            .w_full()
            .p_2p5()
            .gap_2()
            .chamfer_panel()
            .border_1()
            .border_color(primary.opacity(0.65))
            .bg(HudMaterial::modal(c::elevated(), primary, 0.48, 0.85))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::ArrowRight)
                            .xsmall()
                            .text_color(primary),
                    )
                    .child(
                        div()
                            .text_label()
                            .font_semibold()
                            .text_color(c::text())
                            .child("Handoff Bead"),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .chamfer_badge()
                            .bg(primary.opacity(0.16))
                            .font_family(MONO)
                            .text_caption()
                            .font_semibold()
                            .text_color(primary)
                            .child(draft.bead_id.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_caption()
                            .text_color(c::text_muted())
                            .child(format!(
                                "{} · {} → {}",
                                draft.bead_title, from_display, target_label
                            )),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{scope}-handoff-cancel")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_beads_handoff(Some(window), cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .mr_1()
                            .child("Target:"),
                    )
                    .children(targets.into_iter().enumerate().map(|(ix, opt)| {
                        let selected = draft.to_agent.eq_ignore_ascii_case(&opt.agent)
                            && (opt.role.is_none()
                                || draft.to_role.is_none()
                                || draft.to_role == opt.role);
                        let next_agent = opt.agent;
                        let next_role = opt.role;
                        Button::new(SharedString::from(format!(
                            "{scope}-handoff-target-{}-{ix}",
                            opt.id
                        )))
                        .xsmall()
                        .map(|b| if selected { b.primary() } else { b.ghost() })
                        .label(opt.label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(d) = this.beads_hub.handoff_draft.as_mut() {
                                d.to_agent = next_agent.clone();
                                d.to_role = next_role.clone();
                            }
                            cx.notify();
                        }))
                    })),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(Textarea::new(&self.beads_hub.handoff_note_input))
                    .when(show_fallback_hint, |col| {
                        col.child(
                            div()
                                .text_caption()
                                .text_color(c::text_subtle())
                                .truncate()
                                .child(format!("Prior note carried over: {}", draft.fallback_note)),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(
                        HudButton::new(
                            SharedString::from(format!("{scope}-handoff-open-chat")),
                            format!("Handoff & Open Chat ({target_label})"),
                        )
                        .icon(IconName::ArrowRight)
                        .accent(primary)
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_beads_handoff(true, Some(window), cx);
                        }))
                        .build(),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{scope}-handoff-queue")))
                            .ghost()
                            .xsmall()
                            .label("Handoff to Queue")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_beads_handoff(false, Some(window), cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{scope}-handoff-escalate")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowUp)
                            .label(format!("Escalate → {spec_label}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let note = this
                                    .beads_hub
                                    .handoff_draft
                                    .as_ref()
                                    .map(|d| this.resolve_handoff_note(d, cx))
                                    .unwrap_or_default();
                                this.escalate_bead(
                                    esc_bead.clone(),
                                    esc_from.clone(),
                                    note,
                                    Some(window),
                                    cx,
                                );
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new(SharedString::from(format!("{scope}-handoff-release")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Undo)
                            .label("Release to Open")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.release_bead(
                                    rel_bead.clone(),
                                    rel_agent.clone(),
                                    Some(window),
                                    cx,
                                );
                            })),
                    ),
            )
            .into_any_element()
    }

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
                        this.reveal_agent_dock();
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
