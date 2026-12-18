//! Native GPUI Velum Beads & Gas Town Mission Control (`ViewKind::Beads`).
//!
//! 100% pure Rust (zero Go/Dolt): renders the Git-backed `.beads/beads.jsonl`
//! dependency graph, Ready queue, Convoys/Molecules, Gas Town GUPP agent hooks,
//! persistent agent mail/roster, and `.beads/memory.jsonl` directly inside
//! Velum Code 2 with 1-click Agent Dock dispatch.

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use serde_json::Value;

use crate::backend;
mod routing;
use crate::hud::{
    hud_badge, hud_gauge_bar, hud_gauge_bar_animated, HudButton, HudChamfer as _, HudMaterial,
};
use crate::motion;
use crate::ui::UiStyled as _;
use crate::workspace::{dot, pulse_dot};
use crate::{palette as c, Notification, ViewKind, Workspace, CONTENT_WIDTH, MONO};
use routing::{canonical_agent_id_str, provider_display_label, BeadsHandoffDraft};

#[derive(Clone, Debug, Default)]
pub(crate) struct BeadsLiveState {
    pub convoy_running: bool,
    pub convoy_paused: bool,
    pub active_workers: usize,
    pub completed_workers: usize,
    pub total_workers: usize,
    pub chat_working_bead_id: Option<String>,
    pub pinned_bead_id: Option<String>,
    pub pending_peer_handoffs: usize,
    pub unread_mail: usize,
    pub silent_workers: usize,
}

impl BeadsLiveState {
    pub fn is_actively_working(&self) -> bool {
        self.convoy_running || self.chat_working_bead_id.is_some()
    }
}

pub(crate) fn format_elapsed_rfc3339(rfc3339: &str) -> Option<String> {
    let trimmed = rfc3339.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = chrono::DateTime::parse_from_rfc3339(trimmed).ok()?;
    let secs = (chrono::Utc::now().timestamp() - parsed.timestamp()).max(0) as u64;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else if secs < 3600 {
        Some(format!("{}m {:02}s", secs / 60, secs % 60))
    } else {
        Some(format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60))
    }
}

fn convoy_phase_style(phase: &str) -> (&'static str, Hsla) {
    match phase {
        "preparing" => ("PREPARING", c::text_muted()),
        "thinking" => ("THINKING", c::purple()),
        "streaming" => ("STREAMING", c::green()),
        "tool_running" => ("TOOL", c::accent()),
        "silent_warn" => ("SILENT", c::yellow()),
        "staging_handoff" => ("HANDING OFF", c::yellow()),
        "waiting_peer" => ("WAIT PEER", c::yellow()),
        "handed_off" => ("HANDED OFF", c::purple()),
        "escalated" => ("ESCALATED", c::purple()),
        "done" => ("DONE", c::green()),
        "failed" => ("FAILED", c::red()),
        "stopped" => ("STOPPED", c::text_muted()),
        _ => ("ACTIVE", c::accent()),
    }
}

pub(crate) struct ActiveBeadInfo {
    pub id: String,
    pub title: String,
    pub status: String,
    pub convoy: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChatBeadsTab {
    Queue,
    Mail,
    Memory,
    Molecules,
}

impl ChatBeadsTab {
    const ALL: [Self; 4] = [Self::Queue, Self::Mail, Self::Memory, Self::Molecules];

    fn label(self) -> &'static str {
        match self {
            Self::Queue => "Queue",
            Self::Mail => "Mail",
            Self::Memory => "Memory",
            Self::Molecules => "Molecules",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BeadsFilter {
    Ready,
    All,
    InProgress,
    Closed,
}

impl BeadsFilter {
    const ALL: [Self; 4] = [Self::Ready, Self::All, Self::InProgress, Self::Closed];

    fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::All => "All",
            Self::InProgress => "In Progress",
            Self::Closed => "Closed",
        }
    }
}

pub(crate) struct BeadsHubState {
    pub snapshot: Option<Value>,
    pub filter: BeadsFilter,
    pub last_error: Option<String>,
    pub new_title_input: Entity<TextareaState>,
    pub mem_key_input: Entity<TextareaState>,
    pub mem_fact_input: Entity<TextareaState>,
    pub chat_drawer_open: bool,
    pub chat_drawer_gen: u64,
    pub chat_drawer_tab: ChatBeadsTab,
    pub chat_quick_input: Entity<TextareaState>,
    pub chat_mem_key_input: Entity<TextareaState>,
    pub chat_mem_fact_input: Entity<TextareaState>,
    pub dispatch_input: Entity<TextareaState>,
    pub dispatch_target: Option<String>,
    pub(crate) handoff_draft: Option<BeadsHandoffDraft>,
    pub handoff_note_input: Entity<TextareaState>,
    pub convoy_run: Option<backend::ConvoyRunView>,
    pub dag_waves: Vec<backend::DagWaveView>,
    pub policy: backend::BeadsPolicySnapshot,
    pub convoy_provider: &'static str,
    pub convoy_options: backend::RunOptions,
    pub convoy_preview: Option<backend::Provider>,
    pub convoy_parallel: usize,
    pub convoy_isolate_worktrees: bool,
    pub refresh_in_flight: bool,
    pub refresh_pending: bool,
    pub refresh_gen: u64,
}

impl BeadsHubState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let new_title_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("New bead title (e.g. Add OAuth token refresh)…")
        });
        let mem_key_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Memory key (e.g. db-schema)…")
        });
        let mem_fact_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("Durable architectural fact to remember across sessions…")
        });
        let chat_quick_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Quick-add bead title…")
        });
        let chat_mem_key_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Key (e.g. auth-flow)")
        });
        let chat_mem_fact_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Durable fact to remember…")
        });
        let dispatch_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .placeholder("Ask for an update or delegate a task…")
        });
        let handoff_note_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 3)
                .placeholder("Handoff note: what's done, what's next, blockers, files touched…")
        });
        cx.subscribe_in(
            &new_title_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    this.beads_create_from_input(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &chat_quick_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    this.beads_quick_create_from_chat_input(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &mem_key_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    if this
                        .beads_hub
                        .mem_fact_input
                        .read(cx)
                        .value()
                        .trim()
                        .is_empty()
                    {
                        this.beads_hub
                            .mem_fact_input
                            .update(cx, |s, cx| s.focus(window, cx));
                    } else {
                        this.beads_remember_from_input(window, cx);
                    }
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &mem_fact_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    this.beads_remember_from_input(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &chat_mem_key_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    if this
                        .beads_hub
                        .chat_mem_fact_input
                        .read(cx)
                        .value()
                        .trim()
                        .is_empty()
                    {
                        this.beads_hub
                            .chat_mem_fact_input
                            .update(cx, |s, cx| s.focus(window, cx));
                    } else {
                        this.beads_remember_from_chat_input(window, cx);
                    }
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &chat_mem_fact_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    this.beads_remember_from_chat_input(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &dispatch_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    this.send_dispatch(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &handoff_note_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    this.submit_beads_handoff(true, Some(window), cx);
                }
            },
        )
        .detach();
        Self {
            dispatch_input,
            dispatch_target: None,
            handoff_draft: None,
            handoff_note_input,
            snapshot: None,
            filter: BeadsFilter::Ready,
            last_error: None,
            new_title_input,
            mem_key_input,
            mem_fact_input,
            chat_drawer_open: false,
            chat_drawer_gen: 0,
            chat_drawer_tab: ChatBeadsTab::Queue,
            chat_quick_input,
            chat_mem_key_input,
            chat_mem_fact_input,
            convoy_run: None,
            dag_waves: Vec::new(),
            policy: backend::BeadsPolicySnapshot::default(),
            convoy_provider: "antigravity",
            convoy_options: backend::RunOptions::default(),
            convoy_preview: None,
            convoy_parallel: 4,
            convoy_isolate_worktrees: true,
            refresh_in_flight: false,
            refresh_pending: false,
            refresh_gen: 0,
        }
    }
}

impl Workspace {
    pub(crate) fn open_beads_view(&mut self, cx: &mut Context<Self>) {
        self.refresh_beads_hub(cx);
    }

    pub(crate) fn beads_badge(&self) -> Option<String> {
        let snap = self.beads_hub.snapshot.as_ref()?;
        let ready = snap["prime"]["counts"]["ready"].as_u64().unwrap_or(0);
        if ready > 0 {
            Some(ready.to_string())
        } else {
            None
        }
    }

    pub(crate) fn refresh_beads_hub(&mut self, cx: &mut Context<Self>) {
        if self.beads_hub.refresh_in_flight {
            self.beads_hub.refresh_pending = true;
            return;
        }
        self.beads_hub.refresh_in_flight = true;
        self.beads_hub.refresh_pending = false;
        self.beads_hub.refresh_gen = self.beads_hub.refresh_gen.wrapping_add(1);
        let gen = self.beads_hub.refresh_gen;
        let ws = self.workspace_path();
        let app = self.app_handle();
        let task = cx.background_executor().spawn(async move {
            let snap = backend::beads_snapshot(&ws);
            let app_data = app.map(|app| {
                let policy = backend::beads_policy_snapshot(&app);
                let waves = backend::beads_dag_waves(&app, &ws, None).unwrap_or_default();
                let run = backend::beads_convoy_status(&app, &ws);
                (policy, waves, run)
            });
            (ws, snap, app_data)
        });
        cx.spawn(async move |this, cx| {
            let (ws, snap, app_data) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.beads_hub.refresh_in_flight = false;
                if this.beads_hub.refresh_gen == gen && this.workspace_path() == ws {
                    match snap {
                        Ok(snap) => {
                            this.beads_hub.snapshot = Some(snap);
                            this.beads_hub.last_error = None;
                            this.sync_active_bead_with_snapshot();
                        }
                        Err(err) => {
                            this.beads_hub.last_error = Some(err);
                        }
                    }
                    if let Some((policy, waves, run)) = app_data {
                        this.beads_hub.policy = policy;
                        this.beads_hub.dag_waves = waves;
                        this.beads_hub.convoy_run = run;
                        if this.beads_hub.dispatch_target.as_ref().is_some_and(|id| {
                            id.contains("-w")
                                && !this.beads_hub.convoy_run.as_ref().is_some_and(|r| {
                                    r.workers
                                        .iter()
                                        .any(|w| &w.agent_id == id && w.status == "running")
                                })
                        }) {
                            this.beads_hub.dispatch_target = None;
                        }
                    }
                    this.sync_beads_elapsed_ticker(cx);
                    let beads_detail =
                        crate::bootstrap::format_beads_summary(this.beads_hub.snapshot.as_ref());
                    this.bootstrap
                        .complete_stage(crate::bootstrap::BootStage::Beads, beads_detail);
                    cx.notify();
                }
                if this.beads_hub.refresh_pending {
                    this.beads_hub.refresh_pending = false;
                    this.refresh_beads_hub(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn cycle_convoy_parallel(&mut self, cx: &mut Context<Self>) {
        let next = match self.beads_hub.convoy_parallel {
            1 => 2,
            2 => 4,
            4 => 6,
            6 => 8,
            _ => 1,
        };
        self.beads_hub.convoy_parallel = next;
        if let Some(app) = self.app_handle() {
            let active = self
                .beads_hub
                .convoy_run
                .as_ref()
                .is_some_and(|r| matches!(r.status.as_str(), "running" | "paused"));
            if active {
                let ws = self.workspace_path();
                if let Ok(view) = backend::beads_convoy_set_parallel(&app, &ws, next) {
                    self.beads_hub.convoy_run = Some(view);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn update_beads_policy(
        &mut self,
        edit: impl FnOnce(&mut backend::BeadsTriadConfig),
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let mut cfg = self.beads_hub.policy.config.clone();
        edit(&mut cfg);
        self.beads_hub.policy = backend::beads_policy_save(&app, cfg);
        let ws = self.workspace_path();
        self.beads_hub.dag_waves = backend::beads_dag_waves(&app, &ws, None).unwrap_or_default();
        cx.notify();
    }

    pub(crate) fn beads_worker_running_for(
        &self,
        bead_id: &str,
    ) -> Option<backend::ConvoyWorkerView> {
        let run = self.beads_hub.convoy_run.as_ref()?;
        if !matches!(run.status.as_str(), "running" | "paused" | "stopping") {
            return None;
        }
        run.workers
            .iter()
            .rev()
            .find(|w| w.bead_id == bead_id && w.status == "running")
            .cloned()
    }

    pub(crate) fn beads_live_activity(&self) -> BeadsLiveState {
        let ws = self.workspace_path();
        let snap = self.beads_hub.snapshot.as_ref();
        let convoy_run = self.beads_hub.convoy_run.as_ref();
        let convoy_running = convoy_run.is_some_and(|r| r.status == "running");
        let convoy_paused = convoy_run.is_some_and(|r| r.status == "paused");
        let convoy_active = convoy_run
            .is_some_and(|r| matches!(r.status.as_str(), "running" | "paused" | "stopping"));
        let active_workers = if convoy_active {
            convoy_run
                .map(|r| {
                    let running_workers =
                        r.workers.iter().filter(|w| w.status == "running").count();
                    if convoy_running {
                        running_workers.max(r.active_count)
                    } else {
                        running_workers
                    }
                })
                .unwrap_or(0)
        } else {
            0
        };
        let completed_workers = convoy_run.map(|r| r.completed_count).unwrap_or(0);
        let total_workers = convoy_run
            .map(|r| {
                let wave_nodes: usize = r.waves.iter().map(|w| w.nodes.len()).sum();
                wave_nodes
                    .max(r.workers.len())
                    .max(r.completed_count + r.active_count + r.failed_count)
            })
            .unwrap_or(0);
        let silent_workers = if convoy_running {
            convoy_run
                .map(|r| {
                    r.workers
                        .iter()
                        .filter(|w| {
                            w.status == "running" && (w.is_silent || w.phase == "silent_warn")
                        })
                        .count()
                })
                .unwrap_or(0)
        } else {
            0
        };
        let pinned_bead_id = self
            .threads
            .get(self.active)
            .and_then(|t| t.active_bead_id.clone());
        let chat_working_bead_id = self
            .threads
            .get(self.active)
            .filter(|t| t.running)
            .and_then(|t| t.active_bead_id.clone())
            .or_else(|| {
                self.threads
                    .iter()
                    .find(|t| {
                        t.running
                            && t.active_bead_id.is_some()
                            && crate::workspace::same_workspace(&t.workspace, &ws)
                    })
                    .and_then(|t| t.active_bead_id.clone())
            });
        let pending_peer_handoffs = snap
            .and_then(|s| s["beads"].as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|b| {
                        b["status"].as_str() != Some("closed")
                            && b["labels"].as_array().is_some_and(|ls| {
                                ls.iter().any(|l| {
                                    matches!(l.as_str(), Some("convoy-peer" | "convoy-handoff"))
                                })
                            })
                    })
                    .count()
            })
            .unwrap_or(0);
        let unread_mail = snap
            .and_then(|s| s["mail"].as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|m| !m["acked"].as_bool().unwrap_or(false))
                    .count()
            })
            .unwrap_or(0);
        BeadsLiveState {
            convoy_running,
            convoy_paused,
            active_workers,
            completed_workers,
            total_workers,
            chat_working_bead_id,
            pinned_bead_id,
            pending_peer_handoffs,
            unread_mail,
            silent_workers,
        }
    }

    pub(crate) fn open_beads_handoff(
        &mut self,
        bead_id: String,
        from_agent: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.show_view(ViewKind::Beads, cx);
        if self.beads_hub.snapshot.is_none() {
            self.refresh_beads_hub(cx);
        }
        let (draft, _) = self.prepare_handoff_draft(bead_id, from_agent, false, None);
        self.beads_hub.handoff_draft = Some(draft);
        cx.notify();
    }

    pub(crate) fn cycle_bead_triad_assignee(
        &mut self,
        bead_id: &str,
        current: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let ws = self.workspace_path();
        let cfg = &self.beads_hub.policy.config;
        let mut cycle: Vec<String> = Vec::with_capacity(3);
        for raw in [
            cfg.workhorse_provider.as_str(),
            cfg.specialist_provider.as_str(),
            cfg.orchestrator_provider.as_str(),
        ] {
            let norm = canonical_agent_id_str(raw);
            if !norm.is_empty() && !cycle.iter().any(|p| p.eq_ignore_ascii_case(&norm)) {
                cycle.push(norm);
            }
        }
        let cur_norm = current
            .map(canonical_agent_id_str)
            .filter(|s| !s.is_empty());
        let next: Option<String> = match cur_norm.as_deref() {
            None => cycle.first().cloned(),
            Some(cur) => cycle
                .iter()
                .position(|p| p.eq_ignore_ascii_case(cur))
                .and_then(|ix| cycle.get(ix + 1).cloned()),
        };
        match backend::beads_assign(&ws, bead_id, next.as_deref()) {
            Ok(_) => {
                self.refresh_beads_hub(cx);
                let label = next
                    .as_deref()
                    .map(provider_display_label)
                    .unwrap_or_else(|| "auto (Triad rules)".to_string());
                self.beads_notify(format!("Routed `{bead_id}` → `{label}`."), false, cx);
            }
            Err(err) => self.beads_notify(err, true, cx),
        }
    }

    pub(crate) fn send_dispatch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let text = self
            .beads_hub
            .dispatch_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if text.is_empty() {
            return;
        }
        let message = match self.beads_hub.dispatch_target.as_deref() {
            Some(target) => format!("@{target} {text}"),
            None => text,
        };
        let req = self.convoy_request(None);
        // Clear immediately for responsive UX; surface any error via toast/notice.
        self.beads_hub.dispatch_target = None;
        self.beads_hub
            .dispatch_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let task = cx
            .background_executor()
            .spawn(async move { backend::beads_convoy_enqueue(&app, req, &message) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(launch_error) => {
                    this.refresh_beads_hub(cx);
                    if let Some(e) = launch_error {
                        this.beads_notify(e, true, cx);
                    }
                }
                Err(e) => this.beads_notify(e, true, cx),
            });
        })
        .detach();
    }

    /// Dispatches one or more specific beads (or the full ready queue when empty)
    /// into the parallel Convoy Runner — adopting into a running convoy live if
    /// one is already active instead of rejecting with "Convoy is already active".
    pub(crate) fn dispatch_beads_to_convoy(
        &mut self,
        bead_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let req = self.convoy_request(None);
        let parallel = req.max_parallel;
        let label = if bead_ids.is_empty() {
            format!("Ready queue dispatched to Convoy ({parallel}× parallel).")
        } else {
            format!(
                "Dispatched {} to Convoy ({parallel}× parallel).",
                bead_ids.join(", ")
            )
        };
        let task = cx
            .background_executor()
            .spawn(async move { backend::beads_convoy_dispatch(&app, req, bead_ids) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(view) => {
                        this.beads_hub.dag_waves = view.waves.clone();
                        this.beads_hub.convoy_run = Some(view);
                        this.sync_beads_elapsed_ticker(cx);
                        this.refresh_beads_hub(cx);
                        this.beads_notify(label, false, cx);
                    }
                    Err(err) => this.beads_notify(err, true, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn convoy_request(&self, convoy_id: Option<String>) -> backend::ConvoyStartRequest {
        let ws = self.workspace_path();
        let triad_on = self.beads_hub.policy.config.triad_routing_enabled;
        backend::ConvoyStartRequest {
            workspace: ws,
            convoy_id,
            provider: if triad_on {
                "triad".to_owned()
            } else {
                self.beads_hub.convoy_provider.to_owned()
            },
            options: self.beads_hub.convoy_options.clone(),
            max_parallel: self.beads_hub.convoy_parallel,
            isolate_worktrees: self.beads_hub.convoy_isolate_worktrees,
            auto_close: true,
            triad_routing: Some(triad_on),
        }
    }

    pub(crate) fn start_autonomous_convoy(
        &mut self,
        convoy_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let req = self.convoy_request(convoy_id.clone());
        let triad_on = req.triad_routing.unwrap_or(false);
        let parallel = self.beads_hub.convoy_parallel;
        let isolate = self.beads_hub.convoy_isolate_worktrees;
        let route_label = if triad_on {
            format!(
                "Triad ({} → {} + {})",
                self.beads_hub.policy.config.orchestrator_provider,
                self.beads_hub.policy.config.workhorse_provider,
                self.beads_hub.policy.config.specialist_provider,
            )
        } else {
            self.beads_hub.convoy_provider.to_owned()
        };
        let use_dispatch = convoy_id.is_none();
        let task = cx.background_executor().spawn(async move {
            if use_dispatch {
                backend::beads_convoy_dispatch(&app, req, Vec::new())
            } else {
                backend::beads_convoy_start(&app, req)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(view) => {
                        this.beads_hub.dag_waves = view.waves.clone();
                        this.beads_hub.convoy_run = Some(view);
                        this.sync_beads_elapsed_ticker(cx);
                        this.refresh_beads_hub(cx);
                        this.beads_notify(
                            format!(
                                "Autonomous Convoy Runner active ({route_label} × {parallel}, worktrees: {}).",
                                if isolate { "ON" } else { "OFF" }
                            ),
                            false,
                            cx,
                        );
                    }
                    Err(err) => this.beads_notify(err, true, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Canonical Gas Town / Beads agent identity for the active conversation
    /// (matches `backend::beads::canonical_agent_id` used by runner & MCP).
    pub(crate) fn active_beads_agent(&self) -> String {
        if let Some(t) = self.threads.get(self.active) {
            let bot_name = t.bot_id.as_ref().map(|_| t.bot.as_ref());
            backend::beads_canonical_agent_id(t.provider, bot_name)
        } else {
            backend::beads_canonical_agent_id(self.provider, None)
        }
    }

    /// Keep the active thread's pinned Chat bead in two-way sync with `.beads/`:
    /// - Clears `active_bead_id` if the agent closed or burned the bead mid-turn.
    /// - Hydrates `active_bead_id` from a live GUPP hook for this agent after restart
    ///   or when the agent pins a hook via MCP `beads_hook(action="pin")`.
    fn sync_active_bead_with_snapshot(&mut self) {
        let Some(snap) = self.beads_hub.snapshot.as_ref() else {
            return;
        };
        let agent = self.active_beads_agent();
        let Some(thread) = self.threads.get_mut(self.active) else {
            return;
        };
        let beads = snap["beads"].as_array();
        if let Some(current_id) = thread.active_bead_id.as_deref() {
            let still_active = beads
                .and_then(|arr| arr.iter().find(|b| b["id"].as_str() == Some(current_id)))
                .is_some_and(|b| b["status"].as_str() != Some("closed"));
            if !still_active {
                thread.active_bead_id = None;
            }
        }
        if thread.active_bead_id.is_none() {
            let hooked_id = snap["hooks"]
                .as_array()
                .and_then(|hooks| {
                    hooks.iter().find(|h| {
                        h["agent"]
                            .as_str()
                            .is_some_and(|a| a.eq_ignore_ascii_case(&agent))
                    })
                })
                .and_then(|h| h["bead_id"].as_str())
                .filter(|bid| {
                    beads
                        .and_then(|arr| arr.iter().find(|b| b["id"].as_str() == Some(*bid)))
                        .is_some_and(|b| b["status"].as_str() != Some("closed"))
                })
                .map(str::to_string);
            if hooked_id.is_some() {
                thread.active_bead_id = hooked_id;
            }
        }
    }

    fn beads_notify(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        let msg = text.into();
        if error {
            self.beads_hub.last_error = Some(msg.clone());
        } else {
            self.beads_hub.last_error = None;
        }
        self.notifications.push(Notification {
            tab: None,
            text: msg,
            error,
        });
        cx.notify();
    }

    fn beads_init_workspace(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        match backend::beads_init(&ws, Some("vb")) {
            Ok(_) => {
                self.refresh_beads_hub(cx);
                self.beads_notify(
                    "Initialized pure-Rust Velum Beads (.beads/beads.jsonl + SQLite FTS5).",
                    false,
                    cx,
                );
            }
            Err(e) => self.beads_notify(e, true, cx),
        }
    }

    fn beads_create_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .beads_hub
            .new_title_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if title.is_empty() {
            return;
        }
        let ws = self.workspace_path();
        match backend::beads_create(&ws, &title, "task", 1, "") {
            Ok(created) => {
                let id = created["id"].as_str().unwrap_or("bead").to_string();
                self.beads_hub
                    .new_title_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.refresh_beads_hub(cx);
                self.beads_notify(format!("Created bead `{id}`: {title}"), false, cx);
            }
            Err(e) => self.beads_notify(e, true, cx),
        }
    }

    fn beads_remember_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self
            .beads_hub
            .mem_key_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let fact = self
            .beads_hub
            .mem_fact_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if key.is_empty() || fact.is_empty() {
            self.beads_notify("Enter both a memory key and fact.", true, cx);
            return;
        }
        let ws = self.workspace_path();
        match backend::beads_remember(&ws, &key, &fact) {
            Ok(_) => {
                self.beads_hub
                    .mem_key_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.beads_hub
                    .mem_fact_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.refresh_beads_hub(cx);
                self.beads_notify(format!("Saved durable memory `{key}`."), false, cx);
            }
            Err(e) => self.beads_notify(e, true, cx),
        }
    }

    fn beads_pour_builtin(&mut self, template: &str, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        let label = format!("Molecule: {template}");
        match backend::beads_pour_molecule(&ws, template, &label) {
            Ok(res) => {
                let id = res["molecule_id"].as_str().unwrap_or("mol").to_string();
                let n = res["steps_created"].as_u64().unwrap_or(0);
                self.refresh_beads_hub(cx);
                self.beads_notify(
                    format!("Poured `{template}` molecule `{id}` ({n} linked steps)."),
                    false,
                    cx,
                );
            }
            Err(e) => self.beads_notify(e, true, cx),
        }
    }

    fn beads_dispatch_to_agent(
        &mut self,
        id: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.beads_work_in_chat(id, title, window, cx);
    }

    pub(crate) fn beads_ready_count(&self) -> u64 {
        self.beads_hub
            .snapshot
            .as_ref()
            .and_then(|s| s["prime"]["counts"]["ready"].as_u64())
            .unwrap_or(0)
    }

    pub(crate) fn active_bead_info(&self) -> Option<ActiveBeadInfo> {
        let active_id = self
            .threads
            .get(self.active)
            .and_then(|t| t.active_bead_id.as_ref())?
            .clone();
        let snap = self.beads_hub.snapshot.as_ref();
        let bead = snap.and_then(|s| s["beads"].as_array()).and_then(|arr| {
            arr.iter()
                .find(|b| b["id"].as_str() == Some(active_id.as_str()))
        });
        let title = bead
            .and_then(|b| b["title"].as_str())
            .unwrap_or(active_id.as_str())
            .to_string();
        let status = bead
            .and_then(|b| b["status"].as_str())
            .unwrap_or("in_progress")
            .to_string();
        let parent_id = bead
            .and_then(|b| b["parent_id"].as_str())
            .unwrap_or(active_id.as_str());
        let convoy = snap
            .and_then(|s| s["prime"]["convoys"].as_array())
            .and_then(|arr| {
                arr.iter().find(|cv| {
                    cv["id"].as_str() == Some(parent_id)
                        || cv["id"].as_str() == Some(active_id.as_str())
                })
            })
            .and_then(|cv| {
                let done = cv["done"].as_u64()?;
                let total = cv["total"].as_u64()?;
                (total > 0).then_some((done, total))
            });
        Some(ActiveBeadInfo {
            id: active_id,
            title,
            status,
            convoy,
        })
    }

    fn next_ready_bead(&self) -> Option<(String, String)> {
        let ready = self.beads_hub.snapshot.as_ref()?.get("ready")?.as_array()?;
        let pick = ready
            .iter()
            .find(|b| b["kind"].as_str() != Some("molecule"))
            .or_else(|| ready.first())?;
        let id = pick["id"].as_str()?.to_string();
        let title = pick["title"].as_str().unwrap_or(&id).to_string();
        Some((id, title))
    }

    pub(crate) fn toggle_chat_beads_drawer(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let opening = !self.beads_hub.chat_drawer_open;
        self.beads_hub.chat_drawer_open = opening;
        if opening {
            self.beads_hub.chat_drawer_gen = self.beads_hub.chat_drawer_gen.wrapping_add(1);
            self.skills_menu = false;
            self.model_menu = false;
            self.usage_menu = false;
            self.thread_picker_open = false;
            self.more_menu = false;
            self.refresh_beads_hub(cx);
            if let Some(window) = window {
                if self.beads_hub.chat_drawer_tab == ChatBeadsTab::Queue {
                    self.beads_hub
                        .chat_quick_input
                        .update(cx, |s, cx| s.focus(window, cx));
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn open_chat_beads_drawer_tab(
        &mut self,
        tab: ChatBeadsTab,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.beads_hub.chat_drawer_tab = tab;
        self.beads_hub.chat_drawer_open = true;
        self.beads_hub.chat_drawer_gen = self.beads_hub.chat_drawer_gen.wrapping_add(1);
        self.skills_menu = false;
        self.model_menu = false;
        self.usage_menu = false;
        self.thread_picker_open = false;
        self.more_menu = false;
        self.refresh_beads_hub(cx);
        if let Some(window) = window {
            match tab {
                ChatBeadsTab::Queue => self
                    .beads_hub
                    .chat_quick_input
                    .update(cx, |s, cx| s.focus(window, cx)),
                ChatBeadsTab::Memory => self
                    .beads_hub
                    .chat_mem_key_input
                    .update(cx, |s, cx| s.focus(window, cx)),
                ChatBeadsTab::Mail | ChatBeadsTab::Molecules => {}
            }
        }
        cx.notify();
    }

    pub(crate) fn beads_pin_to_chat(&mut self, id: String, claim: bool, cx: &mut Context<Self>) {
        let Some(agent) = self.pin_chat_task(&id, claim, cx) else {
            return;
        };
        self.toast(
            format!("Pinned bead `{id}` to `{agent}`."),
            super::ToastKind::Info,
            cx,
        );
        cx.notify();
    }

    pub(crate) fn beads_unpin_from_chat(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        let agent = self.active_beads_agent();
        if let Err(err) = backend::beads_clear_hook(&ws, &agent) {
            self.toast(err, super::ToastKind::Error, cx);
            return;
        }
        if let Some(t) = self.threads.get_mut(self.active) {
            t.active_bead_id = None;
        }
        self.refresh_beads_hub(cx);
        cx.notify();
    }

    pub(crate) fn beads_work_in_chat(
        &mut self,
        id: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(agent) = self.pin_chat_task(&id, true, cx) else {
            return;
        };
        self.beads_hub.chat_drawer_open = false;
        self.reveal_agent_dock();
        let prompt = format!(
            "Execute Velum Bead `{id}`: {title}\n\n\
             Inspect it via `beads_ready(action=\"show\", id=\"{id}\")`, complete the work, \
             verify tests, and close it with `beads_manage(action=\"close\", id=\"{id}\", summary=\"...\")`."
        );
        self.composer.update(cx, |s, cx| {
            s.set_value(prompt, window, cx);
            s.focus(window, cx);
        });
        self.toast(
            format!("Claimed & pinned `{id}` into Chat (`{agent}`)."),
            super::ToastKind::Success,
            cx,
        );
        cx.notify();
    }

    pub(crate) fn beads_claim_next_in_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_beads_hub(cx);
        if let Some((id, title)) = self.next_ready_bead() {
            self.beads_work_in_chat(id, title, window, cx);
        } else {
            self.toast(
                "No ready beads in queue — create one with /bead <title>.",
                super::ToastKind::Info,
                cx,
            );
        }
    }

    pub(crate) fn beads_close_active_in_chat(
        &mut self,
        summary: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .threads
            .get(self.active)
            .and_then(|t| t.active_bead_id.clone())
        else {
            self.toast(
                "No active bead pinned to this chat.",
                super::ToastKind::Info,
                cx,
            );
            return;
        };
        let ws = self.workspace_path();
        match backend::beads_close(&ws, &id, summary.as_deref(), false) {
            Ok(_) => {
                if let Some(t) = self.threads.get_mut(self.active) {
                    t.active_bead_id = None;
                }
                self.refresh_beads_hub(cx);
                self.toast(
                    format!("Closed bead `{id}`."),
                    super::ToastKind::Success,
                    cx,
                );
            }
            Err(e) => self.toast(e, super::ToastKind::Error, cx),
        }
        cx.notify();
    }

    pub(crate) fn beads_quick_create_in_chat(
        &mut self,
        title: String,
        pin: bool,
        cx: &mut Context<Self>,
    ) {
        let title = title.trim().to_string();
        if title.is_empty() {
            return;
        }
        let ws = self.workspace_path();
        match backend::beads_create(&ws, &title, "task", 1, "") {
            Ok(created) => {
                let id = created["id"].as_str().unwrap_or("bead").to_string();
                if pin && self.pin_chat_task(&id, true, cx).is_none() {
                    return;
                }
                self.refresh_beads_hub(cx);
                self.toast(
                    if pin {
                        format!("Created & pinned `{id}`: {title}")
                    } else {
                        format!("Created bead `{id}`: {title}")
                    },
                    super::ToastKind::Success,
                    cx,
                );
            }
            Err(e) => self.toast(e, super::ToastKind::Error, cx),
        }
        cx.notify();
    }

    pub(crate) fn beads_remember_inline(&mut self, key: &str, fact: &str, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        match backend::beads_remember(&ws, key, fact) {
            Ok(_) => {
                self.refresh_beads_hub(cx);
                self.toast(
                    format!("Saved Beads memory `{key}`."),
                    super::ToastKind::Success,
                    cx,
                );
            }
            Err(e) => self.toast(e, super::ToastKind::Error, cx),
        }
        cx.notify();
    }

    pub(crate) fn beads_quick_create_from_chat_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = self
            .beads_hub
            .chat_quick_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if !title.is_empty() {
            self.beads_hub
                .chat_quick_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.beads_quick_create_in_chat(title, true, cx);
        }
    }

    pub(crate) fn beads_remember_from_chat_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = self
            .beads_hub
            .chat_mem_key_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let fact = self
            .beads_hub
            .chat_mem_fact_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if !key.is_empty() && !fact.is_empty() {
            self.beads_hub
                .chat_mem_key_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.beads_hub
                .chat_mem_fact_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.beads_remember_inline(&key, &fact, cx);
        }
    }

    /// Slim live Beads strip docked at the top of Chat (below `agent_toolbar`).
    pub(crate) fn beads_chat_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let snap = self.beads_hub.snapshot.as_ref();
        let initialized = snap
            .and_then(|s| s["prime"]["initialized"].as_bool())
            .unwrap_or(false);
        let ready_count = snap
            .and_then(|s| s["prime"]["counts"]["ready"].as_u64())
            .unwrap_or(0);
        let mem_count = snap
            .and_then(|s| s["prime"]["counts"]["memories"].as_u64())
            .unwrap_or(0);
        let drawer_open = self.beads_hub.chat_drawer_open;
        let primary = c::accent();
        let active_bead = self.active_bead_info();
        let live = self.beads_live_activity();

        if !initialized && active_bead.is_none() && !live.convoy_running && live.unread_mail == 0 {
            return div().into_any_element();
        }

        let next_ready = self.next_ready_bead();
        let convoy_pill = live.convoy_running.then(|| {
            let active_n = live.active_workers;
            let pill_color = if live.silent_workers > 0 {
                c::yellow()
            } else {
                c::green()
            };
            h_flex()
                .id("chat-beads-convoy-live")
                .h(px(22.))
                .px_1p5()
                .gap_1()
                .items_center()
                .flex_none()
                .chamfer_badge()
                .border_1()
                .border_color(pill_color.opacity(0.5))
                .bg(HudMaterial::badge(c::surface(), pill_color, 0.28))
                .cursor_pointer()
                .text_caption()
                .text_color(pill_color)
                .hover(move |s| {
                    s.border_color(pill_color).bg(HudMaterial::badge(
                        c::element_hover(),
                        pill_color,
                        0.55,
                    ))
                })
                .tooltip(|w, cx| {
                    gpui_component::tooltip::Tooltip::new(
                        "Autonomous Convoy running — open Beads Hub",
                    )
                    .build(w, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_view(ViewKind::Beads, cx);
                }))
                .child(pulse_dot("chat-strip-convoy-dot", pill_color))
                .child(format!("Convoy · {active_n} active"))
        });

        let mail_pill = (live.unread_mail > 0).then(|| {
            let unread = live.unread_mail;
            h_flex()
                .id("chat-beads-mail-pill")
                .h(px(22.))
                .px_1p5()
                .gap_1()
                .items_center()
                .flex_none()
                .chamfer_badge()
                .border_1()
                .border_color(c::yellow().opacity(0.5))
                .bg(HudMaterial::badge(c::surface(), c::yellow(), 0.22))
                .cursor_pointer()
                .text_caption()
                .text_color(c::yellow())
                .hover(|s| {
                    s.border_color(c::yellow()).bg(HudMaterial::badge(
                        c::element_hover(),
                        c::yellow(),
                        0.5,
                    ))
                })
                .tooltip(|w, cx| {
                    gpui_component::tooltip::Tooltip::new("Unread Beads mail — open Mail tab")
                        .build(w, cx)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_chat_beads_drawer_tab(ChatBeadsTab::Mail, Some(window), cx);
                }))
                .child(dot(c::yellow()))
                .child(format!("{unread} mail"))
        });

        let toggle_chip = h_flex()
            .id("chat-beads-strip-toggle")
            .h(px(22.))
            .px_2()
            .gap_1()
            .items_center()
            .flex_none()
            .chamfer_badge()
            .border_1()
            .border_color(if drawer_open {
                primary.opacity(0.75)
            } else {
                c::border().opacity(0.65)
            })
            .bg(if drawer_open {
                HudMaterial::badge(c::element_selected(), primary, 0.65)
            } else {
                HudMaterial::badge(c::surface(), primary, 0.16)
            })
            .cursor_pointer()
            .text_caption()
            .text_color(if drawer_open {
                primary
            } else {
                c::text_muted()
            })
            .hover(move |s| {
                s.border_color(primary.opacity(0.8))
                    .text_color(c::text())
                    .bg(HudMaterial::badge(c::element_hover(), primary, 0.45))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_chat_beads_drawer(Some(window), cx);
            }))
            .child(if ready_count > 0 {
                format!("Beads · {ready_count}")
            } else {
                "Beads".to_string()
            })
            .child(
                Icon::new(if drawer_open {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .size(px(10.)),
            );

        let mut bar = h_flex()
            .h(px(32.))
            .px_3p5()
            .gap_2()
            .items_center()
            .flex_none()
            .bg(HudMaterial::chrome_bar(
                c::surface(),
                primary,
                false,
                if active_bead.is_some() { 0.24 } else { 0.12 },
            ))
            .border_b_1()
            .border_color(c::border().opacity(0.7));

        if let Some(ActiveBeadInfo {
            id,
            title,
            status,
            convoy,
        }) = active_bead
        {
            let is_closed = status == "closed";
            let status_col = if is_closed { c::green() } else { primary };
            let active_thread_running = self.threads.get(self.active).is_some_and(|t| t.running);
            let is_live = active_thread_running || self.beads_worker_running_for(&id).is_some();
            let badge_anim_id = ElementId::Name(format!("chat-active-bead-in-{id}").into());
            let handoff_id = id.clone();
            bar = bar
                .child(motion::appear(
                    badge_anim_id,
                    div().child(hud_badge(
                        "chat-beads-active-id",
                        id.clone(),
                        status_col,
                        is_live,
                    )),
                ))
                .child(
                    h_flex()
                        .id("active-bead-model")
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .cursor_pointer()
                        .text_caption()
                        .font_medium()
                        .text_color(c::text())
                        .hover(|s| s.text_color(c::accent()))
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(
                                "Change this bead’s provider or model",
                            )
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_model_picker(cx)))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(format!("{} · {title}", self.active_provider().label())),
                        )
                        .child(Icon::new(IconName::ChevronDown).xsmall()),
                )
                .when_some(convoy, |row, (done, total)| {
                    let ratio = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
                    row.child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .flex_none()
                            .child(div().w(px(40.)).child(hud_gauge_bar_animated(
                                ElementId::Name(format!("chat-strip-convoy-{id}").into()),
                                ratio,
                                4,
                                primary,
                                px(4.),
                            )))
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(format!("{done}/{total}")),
                            ),
                    )
                })
                .when(!is_closed, |row| {
                    row.child(
                        h_flex()
                            .id("chat-beads-handoff-active")
                            .h(px(22.))
                            .px_1p5()
                            .gap_1()
                            .items_center()
                            .flex_none()
                            .chamfer_badge()
                            .border_1()
                            .border_color(primary.opacity(0.45))
                            .bg(HudMaterial::badge(c::surface(), primary, 0.22))
                            .cursor_pointer()
                            .text_caption()
                            .text_color(primary)
                            .hover(move |s| {
                                s.border_color(primary).bg(HudMaterial::badge(
                                    c::element_hover(),
                                    primary,
                                    0.55,
                                ))
                            })
                            .tooltip(|w, cx| {
                                gpui_component::tooltip::Tooltip::new(
                                    "Hand off active bead to another agent (/handoff)",
                                )
                                .build(w, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let from = this.active_beads_agent();
                                this.open_beads_handoff_in_window(
                                    handoff_id.clone(),
                                    Some(from),
                                    true,
                                    None,
                                    window,
                                    cx,
                                );
                            }))
                            .child(Icon::new(IconName::ArrowRight).size(px(10.)))
                            .child("Handoff"),
                    )
                    .child(
                        h_flex()
                            .id("chat-beads-close-active")
                            .h(px(22.))
                            .px_1p5()
                            .gap_1()
                            .items_center()
                            .flex_none()
                            .chamfer_badge()
                            .border_1()
                            .border_color(c::green().opacity(0.45))
                            .bg(HudMaterial::badge(c::surface(), c::green(), 0.25))
                            .cursor_pointer()
                            .text_caption()
                            .text_color(c::green())
                            .hover(|s| {
                                s.border_color(c::green()).bg(HudMaterial::badge(
                                    c::element_hover(),
                                    c::green(),
                                    0.55,
                                ))
                            })
                            .tooltip(|w, cx| {
                                gpui_component::tooltip::Tooltip::new("Close active bead (/done)")
                                    .build(w, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.beads_close_active_in_chat(None, cx);
                            }))
                            .child(Icon::new(IconName::Check).size(px(11.)))
                            .child("Done"),
                    )
                })
                .child(
                    div()
                        .id("chat-beads-unpin")
                        .w(px(20.))
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .chamfer_badge()
                        .cursor_pointer()
                        .text_color(c::text_subtle())
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        .tooltip(|w, cx| {
                            gpui_component::tooltip::Tooltip::new("Unpin bead from this chat")
                                .build(w, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.beads_unpin_from_chat(cx);
                        }))
                        .child(Icon::new(IconName::Close).size(px(11.))),
                )
                .when_some(convoy_pill, |row, pill| row.child(pill))
                .when_some(mail_pill, |row, pill| row.child(pill))
                .child(toggle_chip);
        } else {
            bar = bar
                .child(
                    Icon::new(IconName::CircleCheck)
                        .size(px(12.))
                        .text_color(if ready_count > 0 { primary } else { c::green() }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .child(if ready_count > 0 {
                            format!("{ready_count} ready · {mem_count} memory")
                        } else {
                            format!("Queue clear · {mem_count} memory")
                        }),
                )
                .when_some(convoy_pill, |row, pill| row.child(pill))
                .when_some(mail_pill, |row, pill| row.child(pill))
                .when_some(next_ready, |row, (next_id, next_title)| {
                    let tip = format!("Claim & work on {next_id}: {next_title}");
                    let id_click = next_id.clone();
                    let title_click = next_title.clone();
                    row.child(
                        h_flex()
                            .id("chat-beads-next")
                            .h(px(22.))
                            .px_2()
                            .gap_1()
                            .items_center()
                            .flex_none()
                            .chamfer_badge()
                            .border_1()
                            .border_color(primary.opacity(0.55))
                            .bg(HudMaterial::badge(c::surface(), primary, 0.30))
                            .cursor_pointer()
                            .text_caption()
                            .text_color(c::text())
                            .hover(move |s| {
                                s.border_color(primary).bg(HudMaterial::badge(
                                    c::element_hover(),
                                    primary,
                                    0.65,
                                ))
                            })
                            .tooltip(move |w, cx| {
                                gpui_component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.beads_work_in_chat(
                                    id_click.clone(),
                                    title_click.clone(),
                                    window,
                                    cx,
                                );
                            }))
                            .child(
                                Icon::new(IconName::ArrowRight)
                                    .size(px(10.))
                                    .text_color(primary),
                            )
                            .child(format!("Next: {next_id}")),
                    )
                })
                .child(toggle_chip);
        }

        bar.into_any_element()
    }

    /// Compact "Up Next from Beads" card embedded directly in the empty Chat welcome stage.
    pub(crate) fn beads_welcome_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(snap) = self.beads_hub.snapshot.as_ref() else {
            return div().into_any_element();
        };
        if !snap["prime"]["initialized"].as_bool().unwrap_or(false) {
            return div().into_any_element();
        }
        let mut queue: Vec<Value> = snap["beads"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter(|b| b["status"].as_str() == Some("in_progress"))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Some(ready) = snap["ready"].as_array() {
            for r in ready {
                if r["kind"].as_str() == Some("molecule") {
                    continue;
                }
                let rid = r["id"].as_str();
                if !queue.iter().any(|q| q["id"].as_str() == rid) {
                    queue.push(r.clone());
                }
            }
            if queue.is_empty() {
                queue.extend(ready.iter().cloned());
            }
        }
        if queue.is_empty() {
            return div().into_any_element();
        }

        let primary = c::accent();
        let ready_count = snap["prime"]["counts"]["ready"].as_u64().unwrap_or(0);
        let mem_count = snap["prime"]["counts"]["memories"].as_u64().unwrap_or(0);
        let active_id = self
            .threads
            .get(self.active)
            .and_then(|t| t.active_bead_id.clone());

        v_flex()
            .w_full()
            .p_2p5()
            .gap_2()
            .chamfer_panel()
            .border_1()
            .border_color(c::border().opacity(0.65))
            .bg(HudMaterial::panel(c::surface(), primary, 0.30, 0.0))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Icon::new(IconName::CircleCheck)
                                    .xsmall()
                                    .text_color(primary),
                            )
                            .child(
                                div()
                                    .text_label()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("Up Next · Beads"),
                            )
                            .child(hud_badge(
                                "welcome-beads-count",
                                format!("{ready_count} ready · {mem_count} mem"),
                                primary,
                                false,
                            )),
                    )
                    .child(
                        div()
                            .id("welcome-beads-open-drawer")
                            .text_caption()
                            .text_color(c::text_subtle())
                            .cursor_pointer()
                            .hover(|s| s.text_color(c::text()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_chat_beads_drawer(Some(window), cx);
                            }))
                            .child("Manage ▾"),
                    ),
            )
            .children(queue.into_iter().take(3).enumerate().map(|(ix, b)| {
                let id = b["id"].as_str().unwrap_or("").to_string();
                let title = b["title"].as_str().unwrap_or("").to_string();
                let status = b["status"].as_str().unwrap_or("open");
                let prio = b["priority"].as_u64().unwrap_or(1);
                let is_active =
                    status == "in_progress" || active_id.as_deref() == Some(id.as_str());
                let id_work = id.clone();
                let title_work = title.clone();
                let surf = c::surface();

                h_flex()
                    .id(("welcome-bead-row", ix))
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .chamfer_tile()
                    .border_1()
                    .border_color(if is_active {
                        primary.opacity(0.65)
                    } else {
                        c::border().opacity(0.50)
                    })
                    .bg(HudMaterial::tile(
                        surf,
                        primary,
                        if is_active { 0.35 } else { 0.0 },
                        0.0,
                    ))
                    .cursor_pointer()
                    .hover(move |s| {
                        s.border_color(primary.opacity(0.85))
                            .bg(HudMaterial::tile(surf, primary, 0.72, 0.0))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.beads_work_in_chat(id_work.clone(), title_work.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .font_family(MONO)
                            .text_caption()
                            .font_semibold()
                            .text_color(primary)
                            .flex_none()
                            .child(id),
                    )
                    .child(
                        div()
                            .px_1()
                            .chamfer_badge()
                            .bg(c::element())
                            .font_family(MONO)
                            .text_size(px(10.))
                            .text_color(c::text_subtle())
                            .flex_none()
                            .child(format!("P{prio}")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_meta()
                            .text_color(c::text())
                            .child(title),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .flex_none()
                            .text_caption()
                            .text_color(primary)
                            .child("Work")
                            .child(Icon::new(IconName::ArrowRight).size(px(11.))),
                    )
            }))
            .into_any_element()
    }

    /// Collapsible DX12 satin obsidian Beads drawer directly inside Chat (above composer).
    pub(crate) fn beads_chat_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.beads_hub.chat_drawer_open {
            return div().into_any_element();
        }
        let snap = self.beads_hub.snapshot.as_ref();
        let initialized = snap
            .and_then(|s| s["prime"]["initialized"].as_bool())
            .unwrap_or(false);
        let ready_count = snap
            .and_then(|s| s["prime"]["counts"]["ready"].as_u64())
            .unwrap_or(0);
        let mem_count = snap
            .and_then(|s| s["prime"]["counts"]["memories"].as_u64())
            .unwrap_or(0);
        let mail_all = snap
            .and_then(|s| s["mail"].as_array())
            .cloned()
            .unwrap_or_default();
        let unread_mail = mail_all
            .iter()
            .filter(|m| !m["acked"].as_bool().unwrap_or(false))
            .count();
        let active_id = self
            .threads
            .get(self.active)
            .and_then(|t| t.active_bead_id.clone());
        let primary = c::accent();
        let tab = self.beads_hub.chat_drawer_tab;
        let show_chat_handoff = self
            .beads_hub
            .handoff_draft
            .as_ref()
            .is_some_and(|d| d.open_in_chat);

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .border_b_1()
            .border_color(c::border().opacity(0.65))
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .children(ChatBeadsTab::ALL.into_iter().map(|t| {
                        let active = !show_chat_handoff && tab == t;
                        let is_unread_mail = t == ChatBeadsTab::Mail && unread_mail > 0;
                        let label = match t {
                            ChatBeadsTab::Queue => format!("{} ({ready_count})", t.label()),
                            ChatBeadsTab::Mail => {
                                if unread_mail > 0 {
                                    format!("{} ({unread_mail})", t.label())
                                } else {
                                    format!("{} ({})", t.label(), mail_all.len())
                                }
                            }
                            ChatBeadsTab::Memory => format!("{} ({mem_count})", t.label()),
                            ChatBeadsTab::Molecules => t.label().to_string(),
                        };
                        h_flex()
                            .id(("chat-beads-tab", t as usize))
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_0p5()
                            .chamfer_badge()
                            .border_1()
                            .border_color(if active {
                                primary.opacity(0.75)
                            } else if is_unread_mail {
                                c::yellow().opacity(0.45)
                            } else {
                                gpui::transparent_black()
                            })
                            .bg(if active {
                                HudMaterial::badge(c::element_selected(), primary, 0.55)
                            } else if is_unread_mail {
                                HudMaterial::badge(c::surface(), c::yellow(), 0.22)
                            } else {
                                gpui::transparent_black().into()
                            })
                            .cursor_pointer()
                            .text_caption()
                            .font_medium()
                            .text_color(if active {
                                c::text()
                            } else if is_unread_mail {
                                c::yellow()
                            } else {
                                c::text_subtle()
                            })
                            .hover(|s| s.text_color(c::text()).bg(c::element_hover()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this
                                    .beads_hub
                                    .handoff_draft
                                    .as_ref()
                                    .is_some_and(|d| d.open_in_chat)
                                {
                                    this.close_beads_handoff(Some(window), cx);
                                }
                                this.beads_hub.chat_drawer_tab = t;
                                cx.notify();
                            }))
                            .when(is_unread_mail, |row| row.child(dot(c::yellow())))
                            .child(label)
                    })),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("chat-beads-open-hub")
                            .ghost()
                            .xsmall()
                            .label("Full Hub")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.beads_hub.chat_drawer_open = false;
                                if this
                                    .beads_hub
                                    .handoff_draft
                                    .as_ref()
                                    .is_some_and(|d| d.open_in_chat)
                                {
                                    this.close_beads_handoff(Some(window), cx);
                                }
                                this.show_view(ViewKind::Beads, cx);
                            })),
                    )
                    .child(
                        Button::new("chat-beads-drawer-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_beads_hub(cx);
                            })),
                    )
                    .child(
                        Button::new("chat-beads-drawer-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.beads_hub.chat_drawer_open = false;
                                if this
                                    .beads_hub
                                    .handoff_draft
                                    .as_ref()
                                    .is_some_and(|d| d.open_in_chat)
                                {
                                    this.close_beads_handoff(Some(window), cx);
                                }
                                cx.notify();
                            })),
                    ),
            );

        let body: AnyElement = if show_chat_handoff {
            div()
                .p_2()
                .child(self.beads_handoff_card("chat", cx))
                .into_any_element()
        } else if !initialized {
            h_flex()
                .p_3()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().text_meta().text_color(c::text_muted()).child(
                    "Initialize `.beads/` to track tasks, molecules, and durable memory in Chat.",
                ))
                .child(
                    HudButton::new("chat-beads-drawer-init", "Init .beads")
                        .accent(primary)
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.beads_init_workspace(cx);
                        }))
                        .build(),
                )
                .into_any_element()
        } else {
            match tab {
                ChatBeadsTab::Queue => {
                    let mut items: Vec<Value> = snap
                        .and_then(|s| s["beads"].as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter(|b| b["status"].as_str() == Some("in_progress"))
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(ready) = snap.and_then(|s| s["ready"].as_array()) {
                        for r in ready {
                            let rid = r["id"].as_str();
                            if !items.iter().any(|b| b["id"].as_str() == rid) {
                                items.push(r.clone());
                            }
                        }
                    }

                    v_flex()
                        .p_2()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(Textarea::new(&self.beads_hub.chat_quick_input)),
                                )
                                .child(
                                    HudButton::new("chat-beads-quick-add", "Add & Pin")
                                        .icon(IconName::Plus)
                                        .accent(primary)
                                        .primary()
                                        .compact()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.beads_quick_create_from_chat_input(window, cx);
                                        }))
                                        .build(),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("chat-beads-queue-scroll")
                                .max_h(px(210.))
                                .overflow_y_scroll()
                                .gap_1()
                                .when(items.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .px_2()
                                            .py_3()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child("No active or ready beads. Add one above or use /bead <title>."),
                                    )
                                })
                                .children(items.into_iter().take(12).enumerate().map(|(ix, b)| {
                                    let id = b["id"].as_str().unwrap_or("").to_string();
                                    let title = b["title"].as_str().unwrap_or("").to_string();
                                    let status = b["status"].as_str().unwrap_or("open");
                                    let assignee = b["assignee"].as_str().map(str::to_string);
                                    let is_pinned = active_id.as_deref() == Some(id.as_str());
                                    let id_pin = id.clone();
                                    let id_work = id.clone();
                                    let title_work = title.clone();
                                    let id_handoff = id.clone();
                                    let from_handoff = assignee.clone();
                                    let id_close = id.clone();

                                    h_flex()
                                        .id(("chat-bead-item", ix))
                                        .w_full()
                                        .px_2()
                                        .py_1()
                                        .gap_2()
                                        .items_center()
                                        .chamfer_button()
                                        .border_1()
                                        .border_color(if is_pinned {
                                            primary.opacity(0.65)
                                        } else {
                                            c::border().opacity(0.45)
                                        })
                                        .bg(HudMaterial::tile(
                                            c::surface(),
                                            primary,
                                            if is_pinned { 0.35 } else { 0.0 },
                                            0.0,
                                        ))
                                        .child(
                                            div()
                                                .w(px(6.))
                                                .h(px(6.))
                                                .rounded_full()
                                                .flex_none()
                                                .bg(if is_pinned || status == "in_progress" {
                                                    c::green()
                                                } else {
                                                    primary
                                                }),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_caption()
                                                .font_semibold()
                                                .text_color(primary)
                                                .flex_none()
                                                .child(id),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_caption()
                                                .text_color(c::text())
                                                .child(title),
                                        )
                                        .child(
                                            Button::new(("chat-bead-pin", ix))
                                                .ghost()
                                                .xsmall()
                                                .label(if is_pinned { "Pinned" } else { "Pin" })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if is_pinned {
                                                        this.beads_unpin_from_chat(cx);
                                                    } else {
                                                        this.beads_pin_to_chat(
                                                            id_pin.clone(),
                                                            true,
                                                            cx,
                                                        );
                                                    }
                                                })),
                                        )
                                        .child(
                                            Button::new(("chat-bead-handoff", ix))
                                                .ghost()
                                                .xsmall()
                                                .label("Handoff")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_beads_handoff_in_window(
                                                            id_handoff.clone(),
                                                            from_handoff.clone(),
                                                            true,
                                                            None,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new(("chat-bead-work", ix))
                                                .primary()
                                                .xsmall()
                                                .label("Work")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.beads_work_in_chat(
                                                            id_work.clone(),
                                                            title_work.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new(("chat-bead-done", ix))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Check)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let ws = this.workspace_path();
                                                    match backend::beads_close(
                                                        &ws,
                                                        &id_close,
                                                        None,
                                                        false,
                                                    ) {
                                                        Ok(_) => {
                                                            if let Some(t) = this
                                                                .threads
                                                                .get_mut(this.active)
                                                                .filter(|t| {
                                                                    t.active_bead_id.as_deref()
                                                                        == Some(id_close.as_str())
                                                                })
                                                            {
                                                                t.active_bead_id = None;
                                                            }
                                                            this.refresh_beads_hub(cx);
                                                            this.toast(
                                                                format!("Closed `{id_close}`."),
                                                                super::ToastKind::Success,
                                                                cx,
                                                            );
                                                        }
                                                        Err(e) => this.toast(
                                                            e,
                                                            super::ToastKind::Error,
                                                            cx,
                                                        ),
                                                    }
                                                })),
                                        )
                                })),
                        )
                        .into_any_element()
                }
                ChatBeadsTab::Mail => {
                    v_flex()
                        .p_2()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .px_1()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(if unread_mail > 0 {
                                            c::yellow()
                                        } else {
                                            c::text_muted()
                                        })
                                        .child(if unread_mail > 0 {
                                            format!("{unread_mail} unread · {} total", mail_all.len())
                                        } else {
                                            format!("All caught up · {} messages", mail_all.len())
                                        }),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("chat-beads-mail-scroll")
                                .max_h(px(210.))
                                .overflow_y_scroll()
                                .gap_1()
                                .when(mail_all.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .px_2()
                                            .py_3()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child("No Gas Town agent mail yet. Handoffs and escalations appear here."),
                                    )
                                })
                                .children(mail_all.into_iter().rev().take(15).enumerate().map(
                                    |(ix, m)| {
                                        let mid = m["id"].as_str().unwrap_or("").to_string();
                                        let from = m["from"].as_str().unwrap_or("").to_string();
                                        let to = m["to"].as_str().unwrap_or("").to_string();
                                        let subj = m["subject"].as_str().unwrap_or("").to_string();
                                        let body_txt = m["body"].as_str().unwrap_or("").trim().to_string();
                                        let bead_id = m["bead_id"]
                                            .as_str()
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_string);
                                        let acked = m["acked"].as_bool().unwrap_or(false);
                                        let has_mid = !mid.is_empty();

                                        v_flex()
                                            .id(("chat-bead-mail", ix))
                                            .w_full()
                                            .px_2()
                                            .py_1p5()
                                            .gap_1()
                                            .chamfer_button()
                                            .border_1()
                                            .border_color(if !acked {
                                                c::yellow().opacity(0.45)
                                            } else {
                                                c::border().opacity(0.4)
                                            })
                                            .bg(HudMaterial::tile(
                                                c::surface(),
                                                if !acked { c::yellow() } else { primary },
                                                if !acked { 0.16 } else { 0.0 },
                                                0.0,
                                            ))
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .when(!acked, |row| row.child(dot(c::yellow())))
                                                    .child(
                                                        div()
                                                            .text_caption()
                                                            .font_semibold()
                                                            .text_color(if acked {
                                                                c::text_muted()
                                                            } else {
                                                                c::yellow()
                                                            })
                                                            .child(format!("{from} → {to}")),
                                                    )
                                                    .when_some(bead_id, |row, bid| {
                                                        row.child(
                                                            div()
                                                                .px_1()
                                                                .chamfer_badge()
                                                                .bg(primary.opacity(0.14))
                                                                .font_family(MONO)
                                                                .text_size(px(10.))
                                                                .text_color(primary)
                                                                .child(bid),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_caption()
                                                            .font_medium()
                                                            .text_color(c::text())
                                                            .child(subj),
                                                    )
                                                    .when(!acked && has_mid, |row| {
                                                        row.child(
                                                            Button::new(("chat-bead-mail-ack", ix))
                                                                .ghost()
                                                                .xsmall()
                                                                .icon(IconName::Check)
                                                                .label("Ack")
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.ack_beads_mail(
                                                                            mid.clone(),
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                        )
                                                    })
                                                    .when(acked, |row| {
                                                        row.child(
                                                            div()
                                                                .text_caption()
                                                                .text_color(c::text_subtle())
                                                                .child("Acked"),
                                                        )
                                                    }),
                                            )
                                            .when(!body_txt.is_empty(), |col| {
                                                col.child(
                                                    div()
                                                        .text_caption()
                                                        .text_color(c::text_muted())
                                                        .truncate()
                                                        .child(body_txt),
                                                )
                                            })
                                    },
                                )),
                        )
                        .into_any_element()
                }
                ChatBeadsTab::Memory => {
                    let memories = snap
                        .and_then(|s| s["memories"].as_array())
                        .cloned()
                        .unwrap_or_default();
                    v_flex()
                        .p_2()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(120.))
                                        .flex_none()
                                        .child(Textarea::new(&self.beads_hub.chat_mem_key_input)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(Textarea::new(&self.beads_hub.chat_mem_fact_input)),
                                )
                                .child(
                                    HudButton::new("chat-beads-mem-save", "Save")
                                        .accent(primary)
                                        .primary()
                                        .compact()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.beads_remember_from_chat_input(window, cx);
                                        }))
                                        .build(),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("chat-beads-mem-scroll")
                                .max_h(px(200.))
                                .overflow_y_scroll()
                                .gap_1()
                                .when(memories.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .px_2()
                                            .py_3()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child("No Beads memories saved yet. Use /remember <key>: <fact>."),
                                    )
                                })
                                .children(memories.into_iter().take(12).enumerate().map(
                                    |(ix, m)| {
                                        let key = m["key"].as_str().unwrap_or("").to_string();
                                        let fact = m["fact"].as_str().unwrap_or("").to_string();
                                        let cite = format!("[Beads Memory `{key}`]: {fact}");
                                        h_flex()
                                            .id(("chat-bead-mem", ix))
                                            .w_full()
                                            .px_2()
                                            .py_1p5()
                                            .gap_2()
                                            .items_start()
                                            .chamfer_button()
                                            .border_1()
                                            .border_color(c::border().opacity(0.45))
                                            .bg(HudMaterial::tile(c::surface(), primary, 0.0, 0.0))
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .font_family(MONO)
                                                            .text_caption()
                                                            .font_semibold()
                                                            .text_color(primary)
                                                            .truncate()
                                                            .child(key),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_caption()
                                                            .text_color(c::text_muted())
                                                            .truncate()
                                                            .child(fact),
                                                    ),
                                            )
                                            .child(
                                                Button::new(("chat-bead-mem-cite", ix))
                                                    .ghost()
                                                    .xsmall()
                                                    .label("+ Cite")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            let cur = this
                                                                .composer
                                                                .read(cx)
                                                                .value()
                                                                .to_string();
                                                            let next = if cur.trim().is_empty() {
                                                                cite.clone()
                                                            } else {
                                                                format!("{cur}\n\n{cite}")
                                                            };
                                                            this.composer.update(cx, |s, cx| {
                                                                s.set_value(next, window, cx);
                                                                s.focus(window, cx);
                                                            });
                                                            this.beads_hub.chat_drawer_open = false;
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                    },
                                )),
                        )
                        .into_any_element()
                }
                ChatBeadsTab::Molecules => {
                    let convoys = snap
                        .and_then(|s| s["prime"]["convoys"].as_array())
                        .cloned()
                        .unwrap_or_default();
                    v_flex()
                        .p_2p5()
                        .gap_2()
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_1p5()
                                .child(
                                    HudButton::new("chat-beads-mol-swarm", "+ Parallel Swarm")
                                        .accent(primary)
                                        .compact()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.beads_pour_builtin("parallel-swarm", cx);
                                        }))
                                        .build(),
                                )
                                .child(
                                    HudButton::new("chat-beads-mol-feat", "+ Feature Delivery")
                                        .accent(primary)
                                        .compact()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.beads_pour_builtin("feature-delivery", cx);
                                        }))
                                        .build(),
                                )
                                .child(
                                    HudButton::new("chat-beads-mol-bug", "+ Bugfix Triage")
                                        .accent(primary)
                                        .compact()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.beads_pour_builtin("bugfix-triage", cx);
                                        }))
                                        .build(),
                                )
                                .child(
                                    HudButton::new("chat-beads-mol-sync", "Sync")
                                        .icon(IconName::RefreshCw)
                                        .accent(primary)
                                        .compact()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let ws = this.workspace_path();
                                            match backend::beads_sync(&ws) {
                                                Ok(_) => {
                                                    this.refresh_beads_hub(cx);
                                                    this.toast(
                                                        "Synced .beads/beads.jsonl.",
                                                        super::ToastKind::Success,
                                                        cx,
                                                    );
                                                }
                                                Err(e) => {
                                                    this.toast(e, super::ToastKind::Error, cx)
                                                }
                                            }
                                        }))
                                        .build(),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("chat-beads-mol-scroll")
                                .max_h(px(210.))
                                .overflow_y_scroll()
                                .gap_1p5()
                                .when(convoys.is_empty(), |d| {
                                    d.child(div().text_caption().text_color(c::text_subtle()).child(
                                        "No active molecules/convoys. Pour a workflow template above.",
                                    ))
                                })
                                .children(convoys.into_iter().take(6).map(|cv| {
                                    let id = cv["id"].as_str().unwrap_or("").to_string();
                                    let title = cv["title"].as_str().unwrap_or("").to_string();
                                    let done = cv["done"].as_u64().unwrap_or(0);
                                    let total = cv["total"].as_u64().unwrap_or(0);
                                    let ratio = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
                                    v_flex()
                                        .p_2()
                                        .gap_1()
                                        .chamfer_button()
                                        .border_1()
                                        .border_color(c::border().opacity(0.45))
                                        .bg(HudMaterial::tile(c::surface(), primary, 0.0, 0.0))
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_caption()
                                                        .font_medium()
                                                        .text_color(c::text())
                                                        .truncate()
                                                        .child(format!("{id} · {title}")),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(MONO)
                                                        .text_caption()
                                                        .text_color(primary)
                                                        .child(format!("{done}/{total}")),
                                                ),
                                        )
                                        .child(hud_gauge_bar_animated(
                                            ElementId::Name(
                                                format!(
                                                    "chat-beads-convoy-{}-{}",
                                                    id, self.beads_hub.chat_drawer_gen
                                                )
                                                .into(),
                                            ),
                                            ratio,
                                            4,
                                            primary,
                                            px(4.),
                                        ))
                                })),
                        )
                        .into_any_element()
                }
            }
        };

        div()
            .w_full()
            .px_3()
            .pb_1p5()
            .flex()
            .justify_center()
            .child(motion::drawer_rise(
                ("chat-beads-drawer", self.beads_hub.chat_drawer_gen),
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .chamfer_modal()
                    .border_1()
                    .border_color(primary.opacity(0.45))
                    .bg(HudMaterial::modal(c::elevated(), primary, 0.42, 0.78))
                    .shadow_lg()
                    .child(header)
                    .child(body),
            ))
            .into_any_element()
    }

    pub(crate) fn beads_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let snap = self.beads_hub.snapshot.as_ref();
        let initialized = snap
            .and_then(|s| s["prime"]["initialized"].as_bool())
            .unwrap_or(false);
        let total = snap
            .and_then(|s| s["prime"]["counts"]["total"].as_u64())
            .unwrap_or(0);
        let ready_count = snap
            .and_then(|s| s["prime"]["counts"]["ready"].as_u64())
            .unwrap_or(0);
        let in_prog = snap
            .and_then(|s| s["prime"]["counts"]["in_progress"].as_u64())
            .unwrap_or(0);
        let closed_count = snap
            .and_then(|s| s["prime"]["counts"]["closed"].as_u64())
            .unwrap_or(0);

        let ratio = if total > 0 {
            closed_count as f32 / total as f32
        } else {
            0.0
        };
        let live = self.beads_live_activity();
        let convoy_is_running = live.convoy_running;
        let show_hub_handoff = self
            .beads_hub
            .handoff_draft
            .as_ref()
            .is_some_and(|d| !d.open_in_chat);
        let spec_label_global =
            provider_display_label(&self.beads_hub.policy.config.specialist_provider);
        let header = h_flex()
            .min_h(px(42.))
            .flex_none()
            .flex_wrap()
            .px_3()
            .py_1p5()
            .gap_2()
            .items_center()
            .bg(HudMaterial::chrome_bar(c::surface(), c::purple(), false, 0.18))
            .border_b_1()
            .border_color(c::border())
            .text_xs()
            .child(div().w(px(3.)).h(px(14.)).flex_none().bg(c::purple()))
            .child(
                Icon::new(IconName::CircleCheck)
                    .xsmall()
                    .text_color(c::green()),
            )
            .child(
                div()
                    .font_semibold()
                    .text_color(c::text())
                    .child("Velum Beads · Rust Gas Town"),
            )
            .child(hud_badge(
                "beads-hdr-status",
                if initialized {
                    format!(
                        "{ready_count} READY · {in_prog} ACTIVE · {closed_count}/{total} DONE"
                    )
                } else {
                    "NOT INITIALIZED".to_string()
                },
                if initialized { c::green() } else { c::yellow() },
                live.is_actively_working(),
            ))
            .when(live.unread_mail > 0, |row| {
                row.child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .h(px(20.))
                        .flex_none()
                        .chamfer_badge()
                        .border_1()
                        .border_color(c::yellow().opacity(0.5))
                        .bg(HudMaterial::badge(c::surface(), c::yellow(), 0.22))
                        .text_caption()
                        .font_semibold()
                        .text_color(c::yellow())
                        .child(dot(c::yellow()))
                        .child(format!("{} MAIL", live.unread_mail)),
                )
            })
            .when(initialized && total > 0, |row| {
                row.child(div().w(px(72.)).child(hud_gauge_bar(
                    ratio,
                    8,
                    c::purple(),
                    px(7.),
                )))
            })
            .child(div().flex_1())
            .when(!initialized, |d| {
                d.child(
                    Button::new("beads-init-btn")
                        .primary()
                        .xsmall()
                        .label("Init .beads")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.beads_init_workspace(cx);
                        })),
                )
            })
            .child(
                Button::new("beads-mol-swarm")
                    .ghost()
                    .xsmall()
                    .label("+ Swarm Mol")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.beads_pour_builtin("parallel-swarm", cx);
                    })),
            )
            .child(
                Button::new("beads-mol-feat")
                    .ghost()
                    .xsmall()
                    .label("+ Feature Mol")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.beads_pour_builtin("feature-delivery", cx);
                    })),
            )
            .child(
                Button::new("beads-mol-bug")
                    .ghost()
                    .xsmall()
                    .label("+ Bugfix Mol")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.beads_pour_builtin("bugfix-triage", cx);
                    })),
            )
            .child(
                Button::new("beads-sync-btn")
                    .ghost()
                    .xsmall()
                    .label("Sync")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ws = this.workspace_path();
                        match backend::beads_sync(&ws) {
                            Ok(v) => {
                                let d = v["duplicates_merged"].as_u64().unwrap_or(0);
                                this.refresh_beads_hub(cx);
                                this.beads_notify(
                                    format!("Reconciled .beads/beads.jsonl ({d} dup merged) & rebuilt FTS5."),
                                    false,
                                    cx,
                                );
                            }
                            Err(e) => this.beads_notify(e, true, cx),
                        }
                    })),
            )
            .child(
                Button::new("beads-compact-btn")
                    .ghost()
                    .xsmall()
                    .label("Compact")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ws = this.workspace_path();
                        match backend::beads_compact(&ws) {
                            Ok(v) => {
                                let n = v["compacted_beads"].as_u64().unwrap_or(0);
                                this.refresh_beads_hub(cx);
                                this.beads_notify(
                                    format!("Compacted {n} closed bead(s)."),
                                    false,
                                    cx,
                                );
                            }
                            Err(e) => this.beads_notify(e, true, cx),
                        }
                    })),
            )
            .child(
                Button::new("beads-refresh-btn")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_beads_hub(cx);
                    })),
            );

        let items: Vec<Value> = match self.beads_hub.filter {
            BeadsFilter::Ready => snap
                .and_then(|s| s["ready"].as_array())
                .cloned()
                .unwrap_or_default(),
            BeadsFilter::All => snap
                .and_then(|s| s["beads"].as_array())
                .cloned()
                .unwrap_or_default(),
            BeadsFilter::InProgress => snap
                .and_then(|s| s["beads"].as_array())
                .map(|arr| {
                    arr.iter()
                        .filter(|b| b["status"].as_str() == Some("in_progress"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            BeadsFilter::Closed => snap
                .and_then(|s| s["beads"].as_array())
                .map(|arr| {
                    arr.iter()
                        .filter(|b| b["status"].as_str() == Some("closed"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
        };

        let filter_bar = h_flex()
            .gap_1()
            .children(BeadsFilter::ALL.into_iter().map(|f| {
                let active = self.beads_hub.filter == f;
                Button::new(SharedString::from(format!("beads-filter-{}", f.label())))
                    .xsmall()
                    .map(|b| if active { b.primary() } else { b.ghost() })
                    .label(f.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.beads_hub.filter = f;
                        cx.notify();
                    }))
            }));

        let hooks_for_cards = snap
            .and_then(|s| s["hooks"].as_array())
            .cloned()
            .unwrap_or_default();
        let active_chat_phase: Option<String> = self
            .threads
            .iter()
            .find(|t| {
                t.running
                    && live.chat_working_bead_id.is_some()
                    && t.active_bead_id.as_deref() == live.chat_working_bead_id.as_deref()
            })
            .map(|t| format!("{} · {}", t.provider.label(), t.monitor.compact_label()));

        let left_col = v_flex()
            .flex_grow_1()
            .flex_basis(px(420.))
            .min_w(px(260.))
            .h_full()
            .p_3()
            .gap_2()
            .border_r_1()
            .border_color(c::border())
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .child(Textarea::new(&self.beads_hub.new_title_input)),
                    )
                    .child(
                        Button::new("beads-create-btn")
                            .primary()
                            .small()
                            .label("+ Bead")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.beads_create_from_input(window, cx);
                            })),
                    ),
            )
            .child(filter_bar)
            .when_some(self.beads_hub.last_error.clone(), |d, err| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(c::element())
                        .text_xs()
                        .text_color(c::red())
                        .child(err),
                )
            })
            .child(
                v_flex()
                    .id("beads-list-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .gap_2()
                    .when(items.is_empty(), |d| {
                        d.child(
                            div()
                                .p_4()
                                .rounded_md()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::border())
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(
                                    "No beads in this view. Create a bead above or click '+ Feature Mol' / '+ Bugfix Mol' to pour a connected Gas Town workflow.",
                                ),
                        )
                    })
                    .children(items.into_iter().enumerate().map(|(idx, b)| {
                        let id = b["id"].as_str().unwrap_or("").to_string();
                        let title = b["title"].as_str().unwrap_or("(untitled)").to_string();
                        let kind = b["kind"].as_str().unwrap_or("task").to_string();
                        let status = b["status"].as_str().unwrap_or("open").to_string();
                        let prio = b["priority"].as_u64().unwrap_or(2);
                        let assignee = b["assignee"].as_str().map(str::to_string);
                        let deps_n = b["deps"].as_array().map(Vec::len).unwrap_or(0);
                        let labels: Vec<String> = b["labels"]
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let is_escalated = labels.iter().any(|l| l == "escalated");
                        let is_convoy_handoff = labels.iter().any(|l| l == "convoy-handoff");
                        let is_convoy_peer = labels.iter().any(|l| l == "convoy-peer");
                        let latest_handoff: Option<(String, String, String)> = b["handoffs"]
                            .as_array()
                            .and_then(|arr| arr.last())
                            .and_then(|h| {
                                let from = h["from"].as_str()?.trim().to_string();
                                let to = h["to"].as_str()?.trim().to_string();
                                let note = h["note"].as_str().unwrap_or("").trim().to_string();
                                if from.is_empty() && to.is_empty() {
                                    None
                                } else {
                                    Some((from, to, note))
                                }
                            });
                        let is_closed = status == "closed";
                        let is_wisp = kind == "wisp";
                        let active_worker = self.beads_worker_running_for(&id);
                        let chat_running =
                            live.chat_working_bead_id.as_deref() == Some(id.as_str());
                        let is_hooked = hooks_for_cards
                            .iter()
                            .any(|h| h["bead_id"].as_str() == Some(id.as_str()));
                        let can_release = !is_closed
                            && (status == "in_progress" || assignee.is_some() || is_hooked);
                        let prio_color = match prio {
                            0 => c::red(),
                            1 => c::yellow(),
                            _ => c::accent(),
                        };
                        let id_run = id.clone();
                        let title_run = title.clone();
                        let id_handoff = id.clone();
                        let from_handoff = assignee.clone();
                        let id_esc = id.clone();
                        let from_esc = assignee.clone();
                        let id_rel = id.clone();
                        let agent_rel = assignee
                            .clone()
                            .unwrap_or_else(|| self.active_beads_agent());
                        let id_done = id.clone();
                        let id_reopen = id.clone();
                        let spec_tip = format!("Escalate to {spec_label_global}");
                        let chat_phase_text = chat_running
                            .then(|| active_chat_phase.clone())
                            .flatten();

                        v_flex()
                            .p_2p5()
                            .gap_1p5()
                            .rounded_md()
                            .bg(c::surface())
                            .border_1()
                            .border_color(if active_worker.is_some() || chat_running {
                                c::green().opacity(0.55)
                            } else if is_escalated {
                                c::purple().opacity(0.55)
                            } else {
                                c::border()
                            })
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap_1p5()
                                    .items_center()
                                    .text_xs()
                                    .when(active_worker.is_some() || chat_running, |row| {
                                        let silent = active_worker
                                            .as_ref()
                                            .is_some_and(|w| w.is_silent || w.phase == "silent_warn");
                                        if silent {
                                            row.child(dot(c::yellow()))
                                        } else {
                                            row.child(pulse_dot(("bead-card-live", idx), c::green()))
                                        }
                                    })
                                    .when(
                                        active_worker.is_none()
                                            && !chat_running
                                            && is_hooked
                                            && !is_closed,
                                        |row| row.child(dot(c::yellow())),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .font_semibold()
                                            .text_color(c::accent())
                                            .child(id),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded_sm()
                                            .bg(c::element())
                                            .text_color(prio_color)
                                            .child(format!("P{prio}")),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded_sm()
                                            .bg(c::element())
                                            .text_color(c::purple())
                                            .child(kind),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded_sm()
                                            .bg(c::element())
                                            .text_color(if is_closed {
                                                c::green()
                                            } else if status == "in_progress" {
                                                c::yellow()
                                            } else {
                                                c::text_muted()
                                            })
                                            .child(status),
                                    )
                                    .when(is_escalated, |d| {
                                        d.child(
                                            div()
                                                .px_1p5()
                                                .rounded_sm()
                                                .bg(c::purple().opacity(0.18))
                                                .font_family(MONO)
                                                .text_meta()
                                                .text_color(c::purple())
                                                .child("ESCALATED"),
                                        )
                                    })
                                    .when(is_convoy_handoff, |d| {
                                        d.child(
                                            div()
                                                .px_1p5()
                                                .rounded_sm()
                                                .bg(c::yellow().opacity(0.18))
                                                .font_family(MONO)
                                                .text_meta()
                                                .text_color(c::yellow())
                                                .child("HANDOFF"),
                                        )
                                    })
                                    .when(is_convoy_peer, |d| {
                                        d.child(
                                            div()
                                                .px_1p5()
                                                .rounded_sm()
                                                .bg(c::accent().opacity(0.18))
                                                .font_family(MONO)
                                                .text_meta()
                                                .text_color(c::accent())
                                                .child("PEER"),
                                        )
                                    })
                                    .when_some(assignee, |d, a| {
                                        d.child(
                                            div()
                                                .text_color(c::text_muted())
                                                .child(format!("@{a}")),
                                        )
                                    })
                                    .when(deps_n > 0, |d| {
                                        d.child(
                                            div()
                                                .text_color(c::text_muted())
                                                .child(format!("{deps_n} dep")),
                                        )
                                    })
                                    .child(div().flex_1())
                                    .when(!is_closed, |d| {
                                        let id_convoy = id_run.clone();
                                        d.child(
                                            Button::new(SharedString::from(format!(
                                                "bead-dispatch-{idx}"
                                            )))
                                            .primary()
                                            .xsmall()
                                            .label("Dispatch")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.dispatch_beads_to_convoy(
                                                    vec![id_convoy.clone()],
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "bead-run-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label("Work")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.beads_dispatch_to_agent(
                                                    id_run.clone(),
                                                    title_run.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "bead-handoff-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label("Handoff")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_beads_handoff_in_window(
                                                    id_handoff.clone(),
                                                    from_handoff.clone(),
                                                    false,
                                                    None,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "bead-escalate-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label("Escalate")
                                            .tooltip(spec_tip)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.escalate_bead(
                                                    id_esc.clone(),
                                                    from_esc.clone(),
                                                    String::new(),
                                                    Some(window),
                                                    cx,
                                                );
                                            })),
                                        )
                                        .when(can_release, |row| {
                                            row.child(
                                                Button::new(SharedString::from(format!(
                                                    "bead-release-{idx}"
                                                )))
                                                .ghost()
                                                .xsmall()
                                                .label("Release")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.release_bead(
                                                            id_rel.clone(),
                                                            agent_rel.clone(),
                                                            Some(window),
                                                            cx,
                                                        );
                                                    },
                                                )),
                                            )
                                        })
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "bead-done-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label(if is_wisp { "Burn" } else { "Close" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let ws = this.workspace_path();
                                                match backend::beads_close(
                                                    &ws,
                                                    &id_done,
                                                    Some("Closed from GPUI Beads"),
                                                    is_wisp,
                                                ) {
                                                    Ok(_) => this.refresh_beads_hub(cx),
                                                    Err(e) => this.beads_notify(e, true, cx),
                                                }
                                            })),
                                        )
                                    })
                                    .when(is_closed, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!(
                                                "bead-reopen-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label("Reopen")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let ws = this.workspace_path();
                                                match backend::beads_reopen(&ws, &id_reopen) {
                                                    Ok(_) => this.refresh_beads_hub(cx),
                                                    Err(e) => this.beads_notify(e, true, cx),
                                                }
                                            })),
                                        )
                                    }),
                            )
                            .child(div().text_sm().text_color(c::text()).child(title))
                            .when_some(active_worker, |card, w| {
                                let (p_lbl, p_col) = convoy_phase_style(&w.phase);
                                let elapsed = format_elapsed_rfc3339(&w.started_at);
                                let tool_text = w.active_tool.as_deref().map(|tool| {
                                    match w.active_tool_detail.as_deref().filter(|d| !d.is_empty())
                                    {
                                        Some(detail) => format!("{tool}: {detail}"),
                                        None => tool.to_string(),
                                    }
                                });
                                let last_line = w.last_line;
                                card.child(
                                    v_flex()
                                        .px_2()
                                        .py_1()
                                        .gap_0p5()
                                        .rounded_sm()
                                        .bg(c::bg())
                                        .border_1()
                                        .border_color(p_col.opacity(0.35))
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .text_meta()
                                                .child(
                                                    div()
                                                        .px_1()
                                                        .rounded_sm()
                                                        .bg(p_col.opacity(0.16))
                                                        .font_family(MONO)
                                                        .text_color(p_col)
                                                        .child(p_lbl),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(MONO)
                                                        .text_color(c::text_muted())
                                                        .child(w.agent_id),
                                                )
                                                .when_some(tool_text, |row, tt| {
                                                    row.child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .font_family(MONO)
                                                            .text_color(c::accent())
                                                            .child(tt),
                                                    )
                                                })
                                                .when_some(elapsed, |row, el| {
                                                    row.child(
                                                        div()
                                                            .font_family(MONO)
                                                            .text_color(c::text_subtle())
                                                            .child(el),
                                                    )
                                                }),
                                        )
                                        .when(!last_line.trim().is_empty(), |box_el| {
                                            box_el.child(
                                                div()
                                                    .text_caption()
                                                    .text_color(c::text_muted())
                                                    .truncate()
                                                    .child(last_line),
                                            )
                                        }),
                                )
                            })
                            .when_some(chat_phase_text, |card, phase_txt| {
                                card.child(
                                    h_flex()
                                        .px_2()
                                        .py_1()
                                        .gap_1p5()
                                        .items_center()
                                        .rounded_sm()
                                        .bg(c::bg())
                                        .border_1()
                                        .border_color(c::green().opacity(0.35))
                                        .text_meta()
                                        .child(
                                            div()
                                                .px_1()
                                                .rounded_sm()
                                                .bg(c::green().opacity(0.16))
                                                .font_family(MONO)
                                                .text_color(c::green())
                                                .child("CHAT ACTIVE"),
                                        )
                                        .child(
                                            div()
                                                .text_color(c::text_muted())
                                                .truncate()
                                                .child(phase_txt),
                                        ),
                                )
                            })
                            .when_some(latest_handoff, |card, (from, to, note)| {
                                card.child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .text_caption()
                                        .child(
                                            div()
                                                .px_1()
                                                .rounded_sm()
                                                .bg(c::element())
                                                .font_family(MONO)
                                                .text_color(c::yellow())
                                                .flex_none()
                                                .child(format!("{from} → {to}")),
                                        )
                                        .when(!note.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_color(c::text_muted())
                                                    .child(note),
                                            )
                                        }),
                                )
                            })
                    })),
            );

        let convoys = snap
            .and_then(|s| s["prime"]["convoys"].as_array())
            .cloned()
            .unwrap_or_default();
        let hooks = snap
            .and_then(|s| s["hooks"].as_array())
            .cloned()
            .unwrap_or_default();
        let agents = snap
            .and_then(|s| s["agents"].as_array())
            .cloned()
            .unwrap_or_default();
        let mail = snap
            .and_then(|s| s["mail"].as_array())
            .cloned()
            .unwrap_or_default();
        let memories = snap
            .and_then(|s| s["memories"].as_array())
            .cloned()
            .unwrap_or_default();

        let convoy_run = self.beads_hub.convoy_run.clone();
        let dag_waves = convoy_run
            .as_ref()
            .filter(|r| !r.waves.is_empty())
            .map(|r| r.waves.clone())
            .unwrap_or_else(|| self.beads_hub.dag_waves.clone());
        let convoy_active = convoy_run
            .as_ref()
            .is_some_and(|r| matches!(r.status.as_str(), "running" | "paused" | "stopping"));
        let convoy_paused = convoy_run.as_ref().is_some_and(|r| r.status == "paused");
        let sel_par = self.beads_hub.convoy_parallel;
        let sel_wt = self.beads_hub.convoy_isolate_worktrees;

        let convoy_runner_card = v_flex()
            .p_2p5()
            .gap_2()
            .rounded_md()
            .bg(c::surface())
            .border_1()
            .border_color(if convoy_active {
                c::accent()
            } else {
                c::border()
            })
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text())
                            .child("Autonomous Convoy Runner"),
                    )
                    .child(hud_badge(
                        "convoy-run-status",
                        convoy_run
                            .as_ref()
                            .map(|r| {
                                let mut s = format!(
                                    "{} · {} active · {} done",
                                    r.status.to_uppercase(),
                                    r.active_count,
                                    r.completed_count
                                );
                                if r.handed_off_count > 0 {
                                    s.push_str(&format!(" · {} handoff", r.handed_off_count));
                                }
                                if r.escalated_count > 0 {
                                    s.push_str(&format!(" · {} esc", r.escalated_count));
                                }
                                s
                            })
                            .unwrap_or_else(|| "IDLE".into()),
                        if convoy_active {
                            c::green()
                        } else {
                            c::text_muted()
                        },
                        convoy_is_running,
                    )),
            )
            .child(motion::busy_line(
                "convoy-runner-busy",
                convoy_is_running,
                c::accent(),
            ))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(self.convoy_provider_controls(cx))
                    .child(
                        Button::new("convoy-par-cycle")
                            .ghost()
                            .xsmall()
                            .label(format!("{sel_par}× Parallel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_convoy_parallel(cx);
                            })),
                    )
                    .child(
                        Button::new("convoy-wt-toggle")
                            .xsmall()
                            .map(|b| if sel_wt { b.primary() } else { b.ghost() })
                            .label(if sel_wt {
                                "Worktrees: ON"
                            } else {
                                "Worktrees: OFF"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.beads_hub.convoy_isolate_worktrees =
                                    !this.beads_hub.convoy_isolate_worktrees;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .when(!convoy_active, |r| {
                        r.child(
                            Button::new("convoy-start-btn")
                                .primary()
                                .xsmall()
                                .label("Run Ready Queue")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_autonomous_convoy(None, cx);
                                })),
                        )
                    })
                    .when(convoy_active && !convoy_paused, |r| {
                        r.child(
                            Button::new("convoy-pause-btn")
                                .ghost()
                                .xsmall()
                                .label("Pause")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(app) = this.app_handle() {
                                        let ws = this.workspace_path();
                                        match backend::beads_convoy_pause(&app, &ws) {
                                            Ok(v) => {
                                                this.beads_hub.convoy_run = Some(v);
                                                this.beads_hub.last_error = None;
                                                this.sync_beads_elapsed_ticker(cx);
                                                cx.notify();
                                            }
                                            Err(err) => this.beads_notify(err, true, cx),
                                        }
                                    }
                                })),
                        )
                    })
                    .when(convoy_paused, |r| {
                        r.child(
                            Button::new("convoy-resume-btn")
                                .primary()
                                .xsmall()
                                .label("Resume")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(app) = this.app_handle() {
                                        let ws = this.workspace_path();
                                        match backend::beads_convoy_resume(&app, &ws) {
                                            Ok(v) => {
                                                this.beads_hub.convoy_run = Some(v);
                                                this.beads_hub.last_error = None;
                                                this.sync_beads_elapsed_ticker(cx);
                                                cx.notify();
                                            }
                                            Err(err) => this.beads_notify(err, true, cx),
                                        }
                                    }
                                })),
                        )
                    })
                    .when(convoy_active, |r| {
                        r.child(
                            Button::new("convoy-stop-btn")
                                .ghost()
                                .xsmall()
                                .label("Stop")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(app) = this.app_handle() {
                                        let ws = this.workspace_path();
                                        match backend::beads_convoy_stop(&app, &ws) {
                                            Ok(v) => {
                                                this.beads_hub.convoy_run = Some(v);
                                                this.beads_hub.last_error = None;
                                                this.sync_beads_elapsed_ticker(cx);
                                                cx.notify();
                                            }
                                            Err(err) => this.beads_notify(err, true, cx),
                                        }
                                    }
                                })),
                        )
                    }),
            )
            .when_some(convoy_run.clone(), |card, run| {
                card.when(!run.workers.is_empty(), |c2| {
                    c2.children(run.workers.into_iter().rev().take(6).enumerate().map(
                        |(wix, w)| {
                            let wt_open = w.worktree_path.clone();
                            let is_running = w.status == "running";
                            let is_silent = w.is_silent || w.phase == "silent_warn";
                            let w_color = match w.status.as_str() {
                                "running" if is_silent => c::yellow(),
                                "running" => c::accent(),
                                "done" => c::green(),
                                _ => c::red(),
                            };
                            let (phase_label, phase_col) = convoy_phase_style(&w.phase);
                            let show_phase = !w.phase.is_empty();
                            let elapsed = format_elapsed_rfc3339(&w.started_at);
                            let tool_label = w.active_tool.as_deref().map(|tool| {
                                match w.active_tool_detail.as_deref().filter(|d| !d.is_empty()) {
                                    Some(detail) => format!("{tool}: {detail}"),
                                    None => tool.to_string(),
                                }
                            });
                            let lineage = match (
                                w.handed_off_from.as_deref().filter(|s| !s.is_empty()),
                                w.handed_off_to.as_deref().filter(|s| !s.is_empty()),
                            ) {
                                (Some(src), Some(dst)) => Some(format!("{src} → {dst}")),
                                (Some(src), None) => Some(format!("from {src}")),
                                (None, Some(dst)) => Some(format!("→ {dst}")),
                                (None, None) => None,
                            };
                            v_flex()
                                .id(("convoy-worker", wix))
                                .p_1p5()
                                .gap_0p5()
                                .rounded_sm()
                                .bg(c::bg())
                                .border_1()
                                .border_color(if is_running && is_silent {
                                    c::yellow().opacity(0.55)
                                } else if is_running {
                                    c::accent().opacity(0.45)
                                } else {
                                    c::border()
                                })
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .items_center()
                                        .child(if is_running {
                                            if is_silent {
                                                dot(c::yellow()).into_any_element()
                                            } else {
                                                pulse_dot(("convoy-worker-live", wix), c::green())
                                                    .into_any_element()
                                            }
                                        } else {
                                            dot(w_color).into_any_element()
                                        })
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_meta()
                                                .text_color(w_color)
                                                .child(format!("{} · {}", w.bead_id, w.agent_id)),
                                        )
                                        .when(!w.role.is_empty(), |row| {
                                            let rc = match w.role.as_str() {
                                                "specialist" | "escalated" => c::purple(),
                                                "orchestrator" => c::yellow(),
                                                _ => c::accent(),
                                            };
                                            row.child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(rc.opacity(0.14))
                                                    .font_family(MONO)
                                                    .text_meta()
                                                    .text_color(rc)
                                                    .child(w.role.to_uppercase()),
                                            )
                                        })
                                        .when(show_phase, |row| {
                                            row.child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(phase_col.opacity(0.16))
                                                    .font_family(MONO)
                                                    .text_meta()
                                                    .text_color(phase_col)
                                                    .child(phase_label),
                                            )
                                        })
                                        .when_some(elapsed, |row, el| {
                                            row.child(
                                                div()
                                                    .font_family(MONO)
                                                    .text_meta()
                                                    .text_color(c::text_subtle())
                                                    .child(el),
                                            )
                                        })
                                        .child(div().flex_1())
                                        .when_some(wt_open, |row, wt| {
                                            row.child(
                                                Button::new(("convoy-wt-open", wix))
                                                    .ghost()
                                                    .xsmall()
                                                    .label("Open Worktree")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.switch_workspace_to(
                                                                wt.clone(),
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                                .when(tool_label.is_some() || lineage.is_some(), |col| {
                                    col.child(
                                        h_flex()
                                            .gap_1p5()
                                            .items_center()
                                            .text_caption()
                                            .when_some(tool_label, |row, tl| {
                                                row.child(
                                                    div()
                                                        .px_1()
                                                        .rounded_sm()
                                                        .bg(c::accent().opacity(0.14))
                                                        .font_family(MONO)
                                                        .text_color(c::accent())
                                                        .truncate()
                                                        .child(tl),
                                                )
                                            })
                                            .when_some(lineage, |row, lin| {
                                                row.child(
                                                    div()
                                                        .px_1()
                                                        .rounded_sm()
                                                        .bg(c::purple().opacity(0.14))
                                                        .font_family(MONO)
                                                        .text_color(c::purple())
                                                        .child(lin),
                                                )
                                            }),
                                    )
                                })
                                .when(!w.last_line.trim().is_empty(), |col| {
                                    col.child(
                                        div()
                                            .text_label()
                                            .text_color(c::text_muted())
                                            .truncate()
                                            .child(w.last_line),
                                    )
                                })
                        },
                    ))
                })
            })
            .when(!dag_waves.is_empty(), |card| {
                card.child(
                    v_flex()
                        .gap_1()
                        .pt_1()
                        .border_t_1()
                        .border_color(c::border())
                        .child(
                            div()
                                .text_meta()
                                .font_semibold()
                                .text_color(c::text_muted())
                                .child(format!("Live DAG Waves ({})", dag_waves.len())),
                        )
                        .children(dag_waves.into_iter().take(5).map(|wave| {
                            h_flex()
                                .gap_1()
                                .flex_wrap()
                                .items_center()
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(format!("W{}:", wave.wave)),
                                )
                                .children(wave.nodes.into_iter().take(6).enumerate().map(
                                    |(nix, n)| {
                                        let node_worker = self.beads_worker_running_for(&n.id);
                                        let node_live = node_worker.is_some()
                                            || live.chat_working_bead_id.as_deref()
                                                == Some(n.id.as_str());
                                        let node_silent = node_worker.as_ref().is_some_and(|w| {
                                            w.is_silent || w.phase == "silent_warn"
                                        });
                                        let nc = match n.status.as_str() {
                                            "closed" => c::green(),
                                            "in_progress" => c::accent(),
                                            _ => match n.routed_role.as_str() {
                                                "specialist" => c::purple(),
                                                "orchestrator" => c::yellow(),
                                                _ => c::text_muted(),
                                            },
                                        };
                                        let short_prov = match n.routed_provider.as_str() {
                                            "antigravity" | "agy" => "AGY",
                                            "codex" => "Codex",
                                            "muse" => "Muse",
                                            "claude" => "Claude",
                                            other if !other.is_empty() => other,
                                            _ => "Auto",
                                        };
                                        let bid = n.id.clone();
                                        let cur_assignee = n.assignee.clone();
                                        h_flex()
                                            .id(("dag-wave-node", wave.wave * 100 + nix))
                                            .items_center()
                                            .gap_1()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(c::bg())
                                            .border_1()
                                            .border_color(if node_live {
                                                c::green().opacity(0.65)
                                            } else {
                                                nc.opacity(0.45)
                                            })
                                            .cursor_pointer()
                                            .hover(|s| s.bg(c::element_hover()))
                                            .font_family(MONO)
                                            .text_label()
                                            .text_color(nc)
                                            .when(node_live, |row| {
                                                if node_silent {
                                                    row.child(dot(c::yellow()))
                                                } else {
                                                    row.child(pulse_dot(
                                                        ("dag-wave-live", wave.wave * 100 + nix),
                                                        c::green(),
                                                    ))
                                                }
                                            })
                                            .child(format!("{} · {short_prov}", n.id))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.cycle_bead_triad_assignee(
                                                    &bid,
                                                    cur_assignee.as_deref(),
                                                    cx,
                                                );
                                            }))
                                    },
                                ))
                        })),
                )
            });

        let policy_snap = self.beads_hub.policy.clone();
        let p_cfg = policy_snap.config.clone();
        let p_stats = policy_snap.stats.clone();
        let enf = p_cfg.enforcement;
        let enf_color = match enf {
            backend::BeadsEnforcementMode::Strict => c::red(),
            backend::BeadsEnforcementMode::Required => c::green(),
            backend::BeadsEnforcementMode::Off => c::text_muted(),
        };
        let cycle_triad_provider = |cur: &str| -> String {
            match cur {
                "muse" => "antigravity".into(),
                "antigravity" => "codex".into(),
                "codex" => "claude".into(),
                "claude" => "hermes".into(),
                _ => "muse".into(),
            }
        };
        let orch_cur = p_cfg.orchestrator_provider.clone();
        let work_cur = p_cfg.workhorse_provider.clone();
        let spec_cur = p_cfg.specialist_provider.clone();
        let triad_card = v_flex()
            .p_2p5()
            .gap_2()
            .rounded_md()
            .bg(c::surface())
            .border_1()
            .border_color(enf_color.opacity(0.5))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text())
                            .child("Mandatory Process & Triad Router"),
                    )
                    .child(hud_badge(
                        "beads-enf-badge",
                        enf.label().to_uppercase(),
                        enf_color,
                        false,
                    )),
            )
            .child(
                h_flex().gap_1().children(
                    [
                        (backend::BeadsEnforcementMode::Off, "Off", "enf-off"),
                        (
                            backend::BeadsEnforcementMode::Required,
                            "Required",
                            "enf-req",
                        ),
                        (
                            backend::BeadsEnforcementMode::Strict,
                            "Strict",
                            "enf-strict",
                        ),
                    ]
                    .into_iter()
                    .map(|(mode, label, bid)| {
                        let active = enf == mode;
                        Button::new(bid)
                            .xsmall()
                            .map(|b| if active { b.primary() } else { b.ghost() })
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update_beads_policy(|c| c.enforcement = mode, cx);
                            }))
                    }),
                ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("triad-role-orch")
                            .ghost()
                            .xsmall()
                            .label(format!("Orchestrator: {}", orch_cur))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = cycle_triad_provider(&orch_cur);
                                this.update_beads_policy(|c| c.orchestrator_provider = next, cx);
                            })),
                    )
                    .child(
                        Button::new("triad-role-work")
                            .ghost()
                            .xsmall()
                            .label(format!("Workhorse: {}", work_cur))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = cycle_triad_provider(&work_cur);
                                this.update_beads_policy(|c| c.workhorse_provider = next, cx);
                            })),
                    )
                    .child(
                        Button::new("triad-role-spec")
                            .ghost()
                            .xsmall()
                            .label(format!("Assets/Hard: {}", spec_cur))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = cycle_triad_provider(&spec_cur);
                                this.update_beads_policy(|c| c.specialist_provider = next, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("triad-route-toggle")
                            .xsmall()
                            .map(|b| {
                                if p_cfg.triad_routing_enabled {
                                    b.primary()
                                } else {
                                    b.ghost()
                                }
                            })
                            .label(if p_cfg.triad_routing_enabled {
                                "Triad: ON"
                            } else {
                                "Triad: OFF"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.update_beads_policy(
                                    |c| c.triad_routing_enabled = !c.triad_routing_enabled,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("triad-autoinit-toggle")
                            .xsmall()
                            .map(|b| {
                                if p_cfg.auto_init {
                                    b.primary()
                                } else {
                                    b.ghost()
                                }
                            })
                            .label(if p_cfg.auto_init {
                                "Auto-Init: ON"
                            } else {
                                "Auto-Init: OFF"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.update_beads_policy(|c| c.auto_init = !c.auto_init, cx);
                            })),
                    )
                    .child(
                        Button::new("triad-escalate-toggle")
                            .xsmall()
                            .map(|b| {
                                if p_cfg.auto_escalate_to_specialist {
                                    b.primary()
                                } else {
                                    b.ghost()
                                }
                            })
                            .label(format!(
                                "Escalate→{}: {}",
                                provider_display_label(&p_cfg.specialist_provider),
                                if p_cfg.auto_escalate_to_specialist {
                                    "ON"
                                } else {
                                    "OFF"
                                }
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.update_beads_policy(
                                    |c| {
                                        c.auto_escalate_to_specialist =
                                            !c.auto_escalate_to_specialist
                                    },
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("triad-autocap-toggle")
                            .xsmall()
                            .map(|b| {
                                if p_cfg.auto_create_audit_bead {
                                    b.primary()
                                } else {
                                    b.ghost()
                                }
                            })
                            .label(if p_cfg.auto_create_audit_bead {
                                "Auto-Capture: ON"
                            } else {
                                "Auto-Capture: OFF"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.update_beads_policy(
                                    |c| c.auto_create_audit_bead = !c.auto_create_audit_bead,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                div()
                    .font_family(MONO)
                    .text_meta()
                    .text_color(c::text_muted())
                    .child(format!(
                        "Compliant {} · Violations {} · Escalations {} · Strict Blocks {}",
                        p_stats.compliant_turns,
                        p_stats.off_bead_violations,
                        p_stats.specialist_escalations,
                        p_stats.strict_blocks,
                    )),
            );

        let right_col = v_flex()
            .id("beads-right-scroll")
            .flex_grow_1()
            .flex_basis(px(340.))
            .min_w(px(260.))
            .max_w(px(440.))
            .h_full()
            .overflow_y_scroll()
            .p_3()
            .gap_3()
            .child(triad_card)
            .child(convoy_runner_card)
            .child(
                v_flex()
                    .p_2p5()
                    .gap_1p5()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::accent())
                            .child(format!("Active Convoys & Molecules ({})", convoys.len())),
                    )
                    .when(convoys.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No active convoys or poured molecules."),
                        )
                    })
                    .children(convoys.into_iter().map(|cv| {
                        let cid = cv["id"].as_str().unwrap_or("").to_string();
                        let ctitle = cv["title"].as_str().unwrap_or("").to_string();
                        let done = cv["done"].as_u64().unwrap_or(0);
                        let tot = cv["total"].as_u64().unwrap_or(0);
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .child(div().font_family(MONO).text_color(c::purple()).child(cid))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_color(c::text())
                                    .child(ctitle),
                            )
                            .child(div().text_color(c::green()).child(format!("{done}/{tot}")))
                    })),
            )
            .child(
                v_flex()
                    .p_2p5()
                    .gap_1p5()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::yellow())
                            .child(format!(
                                "Gas Town GUPP Hooks ({}) & Roster ({})",
                                hooks.len(),
                                agents.len()
                            )),
                    )
                    .when(hooks.is_empty() && agents.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No pinned GUPP hooks or active agent identities yet."),
                        )
                    })
                    .children(hooks.into_iter().enumerate().map(|(hix, hk)| {
                        let ag = hk["agent"].as_str().unwrap_or("").to_string();
                        let bid = hk["bead_id"].as_str().unwrap_or("").to_string();
                        let role = hk["role"].as_str().unwrap_or("").trim().to_string();
                        let branch = hk["branch"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let worktree = hk["worktree"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let handed_off_from = hk["handed_off_from"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let note = hk["handoff_note"].as_str().unwrap_or("").trim().to_string();
                        let ag_handoff = ag.clone();
                        let bid_handoff = bid.clone();
                        let ag_clear = ag.clone();
                        let bid_clear = bid.clone();
                        v_flex()
                            .id(("gupp-hook-row", hix))
                            .p_1p5()
                            .gap_1()
                            .rounded_sm()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::border())
                            .text_xs()
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .items_center()
                                    .child(div().font_semibold().text_color(c::yellow()).child(ag))
                                    .child(div().text_color(c::text_muted()).child("→"))
                                    .child(
                                        div().font_family(MONO).text_color(c::accent()).child(bid),
                                    )
                                    .when(!role.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .px_1()
                                                .rounded_sm()
                                                .bg(c::element())
                                                .font_family(MONO)
                                                .text_meta()
                                                .text_color(c::text_muted())
                                                .child(role),
                                        )
                                    })
                                    .when_some(branch, |row, br| {
                                        row.child(
                                            div()
                                                .px_1()
                                                .rounded_sm()
                                                .bg(c::accent().opacity(0.14))
                                                .font_family(MONO)
                                                .text_meta()
                                                .text_color(c::accent())
                                                .child(br),
                                        )
                                    })
                                    .when_some(handed_off_from, |row, from| {
                                        row.child(
                                            div()
                                                .px_1()
                                                .rounded_sm()
                                                .bg(c::purple().opacity(0.16))
                                                .font_family(MONO)
                                                .text_meta()
                                                .text_color(c::purple())
                                                .child(format!("from {from}")),
                                        )
                                    })
                                    .child(div().flex_1())
                                    .child(
                                        Button::new(("hook-handoff", hix))
                                            .ghost()
                                            .xsmall()
                                            .label("Handoff")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_beads_handoff_in_window(
                                                    bid_handoff.clone(),
                                                    Some(ag_handoff.clone()),
                                                    false,
                                                    None,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new(("hook-clear", hix))
                                            .ghost()
                                            .xsmall()
                                            .label("Clear")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let ws = this.workspace_path();
                                                match backend::beads_clear_hook(&ws, &ag_clear) {
                                                    Ok(_) => {
                                                        for t in &mut this.threads {
                                                            if t.active_bead_id.as_deref()
                                                                == Some(bid_clear.as_str())
                                                                && crate::workspace::same_workspace(
                                                                    &t.workspace,
                                                                    &ws,
                                                                )
                                                            {
                                                                t.active_bead_id = None;
                                                            }
                                                        }
                                                        this.refresh_beads_hub(cx);
                                                    }
                                                    Err(err) => this.beads_notify(err, true, cx),
                                                }
                                            })),
                                    )
                                    .when_some(worktree, |row, wt| {
                                        row.child(
                                            Button::new(("hook-worktree", hix))
                                                .ghost()
                                                .xsmall()
                                                .label("Worktree")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.switch_workspace_to(wt.clone(), cx);
                                                })),
                                        )
                                    }),
                            )
                            .when(!note.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_caption()
                                        .text_color(c::text_muted())
                                        .truncate()
                                        .child(note),
                                )
                            })
                    }))
                    .children(agents.into_iter().map(|ag| {
                        let name = ag["name"].as_str().unwrap_or("").to_string();
                        let role = ag["role"].as_str().unwrap_or("polecat").to_string();
                        let st = ag["status"].as_str().unwrap_or("idle").to_string();
                        let done = ag["completed_count"].as_u64().unwrap_or(0);
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(c::text())
                                    .child(format!("{name} ({role})")),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_color(c::text_muted())
                                    .child(format!("{st} · {done} done")),
                            )
                    })),
            )
            .when(!mail.is_empty(), |d| {
                let unread_count = mail
                    .iter()
                    .filter(|m| !m["acked"].as_bool().unwrap_or(false))
                    .count();
                d.child(
                    v_flex()
                        .p_2p5()
                        .gap_1p5()
                        .rounded_md()
                        .bg(c::surface())
                        .border_1()
                        .border_color(if unread_count > 0 {
                            c::yellow().opacity(0.45)
                        } else {
                            c::border()
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(c::purple())
                                        .child(format!("Gas Town Agent Mail ({})", mail.len())),
                                )
                                .when(unread_count > 0, |row| {
                                    row.child(
                                        h_flex()
                                            .items_center()
                                            .gap_1()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(c::yellow().opacity(0.16))
                                            .font_family(MONO)
                                            .text_meta()
                                            .text_color(c::yellow())
                                            .child(dot(c::yellow()))
                                            .child(format!("{unread_count} unread")),
                                    )
                                }),
                        )
                        .children(mail.into_iter().rev().take(8).enumerate().map(|(mix, m)| {
                            let mid = m["id"].as_str().unwrap_or("").to_string();
                            let from = m["from"].as_str().unwrap_or("").to_string();
                            let to = m["to"].as_str().unwrap_or("").to_string();
                            let subj = m["subject"].as_str().unwrap_or("").to_string();
                            let body_txt = m["body"].as_str().unwrap_or("").trim().to_string();
                            let bead_id = m["bead_id"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string);
                            let acked = m["acked"].as_bool().unwrap_or(false);
                            let has_mid = !mid.is_empty();
                            v_flex()
                                .id(("hub-mail-row", mix))
                                .p_1p5()
                                .gap_0p5()
                                .rounded_sm()
                                .bg(c::bg())
                                .border_1()
                                .border_color(if !acked {
                                    c::yellow().opacity(0.35)
                                } else {
                                    c::border()
                                })
                                .text_xs()
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .when(!acked, |row| row.child(dot(c::yellow())))
                                        .child(
                                            div()
                                                .font_semibold()
                                                .text_color(if acked {
                                                    c::text_muted()
                                                } else {
                                                    c::yellow()
                                                })
                                                .child(format!("{from} → {to}")),
                                        )
                                        .when_some(bead_id, |row, bid| {
                                            row.child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(c::accent().opacity(0.14))
                                                    .font_family(MONO)
                                                    .text_meta()
                                                    .text_color(c::accent())
                                                    .child(bid),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(c::text())
                                                .child(subj),
                                        )
                                        .when(!acked && has_mid, |row| {
                                            row.child(
                                                Button::new(("hub-mail-ack", mix))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::Check)
                                                    .label("Ack")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.ack_beads_mail(mid.clone(), cx);
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                                .when(!body_txt.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .text_caption()
                                            .text_color(c::text_muted())
                                            .truncate()
                                            .child(body_txt),
                                    )
                                })
                        })),
                )
            })
            .child(
                v_flex()
                    .p_2p5()
                    .gap_2()
                    .rounded_md()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::green())
                            .child(format!("Durable Project Memory ({})", memories.len())),
                    )
                    .child(Textarea::new(&self.beads_hub.mem_key_input))
                    .child(Textarea::new(&self.beads_hub.mem_fact_input))
                    .child(
                        Button::new("beads-remember-btn")
                            .primary()
                            .xsmall()
                            .label("Save Memory")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.beads_remember_from_input(window, cx);
                            })),
                    )
                    .children(memories.into_iter().take(12).map(|m| {
                        let k = m["key"].as_str().unwrap_or("").to_string();
                        let f = m["fact"].as_str().unwrap_or("").to_string();
                        v_flex()
                            .pt_1()
                            .border_t_1()
                            .border_color(c::border())
                            .text_xs()
                            .child(div().font_family(MONO).text_color(c::accent()).child(k))
                            .child(div().text_color(c::text_muted()).child(f))
                    })),
            );

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(self.bead_route_bar("board-route", cx))
            .when(show_hub_handoff, |panel| {
                panel.child(
                    div()
                        .px_3()
                        .pt_2()
                        .flex_none()
                        .child(self.beads_handoff_card("hub", cx)),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(left_col)
                    .child(right_col),
            )
            .into_any_element()
    }
}
