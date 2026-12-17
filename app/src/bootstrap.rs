//! Native GPUI + DX12 opening animation & multi-stage startup bootstrap screen.
//!
//! Tracks real application initialization milestones (GPU shell & extensions,
//! headless agent backend & preferences/theme, workspace file index & Git
//! branch, AI provider CLIs, language toolchains/LSP, and Beads/studios) while
//! presenting a calm, Satin Obsidian DX12 shader choreography around the Velum
//! prism mark.
//!
//! Once the workspace reveals (`BootPhase::Done`), the overlay unmounts
//! completely and its ticker task exits, guaranteeing 0% idle GPU wakeups
//! under demand-driven vsync.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{h_flex, shimmer::ShimmerText, v_flex, Icon, IconName, StyledExt as _};

use crate::hud::{HudButton, HudChamfer as _, HudMaterial};
use crate::motion;
use crate::palette as c;
use crate::panels::folder_name;
use crate::ui::UiStyled as _;
use crate::{Workspace, MONO};

/// Minimum time the opening choreography stays visible (measured after the
/// first rendered frame is presented) before revealing the workspace on fast
/// machines, preventing an abrupt flash.
const MIN_INTRO_MS: u64 = 2_000;
/// Maximum time we wait for non-critical soft stages (file index, PATH CLI
/// scan, toolchains) after the backend is ready. Any still-running soft stages
/// finish silently in the background once this grace window passes.
const SOFT_WAIT_CAP_MS: u64 = 2_500;
/// Hard safety watchdog (measured from app creation) so an unresponsive backend
/// or headless test can never trap the user on the loading screen.
const HARD_TIMEOUT_MS: u64 = 7_500;
/// Satisfying 100% hold ("Workspace ready") before the curtain lifts.
const COMPLETE_HOLD_MS: u64 = 550;
/// Smooth lift-and-dissolve exit transition duration.
const EXIT_DURATION_MS: u64 = 480;
/// Minimum visual settle beat (ms after first visible frame) for each of the 6
/// subsystem tiles so ultra-fast launches visibly check off down the matrix
/// after the tiles fade in rather than popping straight to 100% before frame 1.
/// Genuine slow stages still wait honestly until their real work completes, and
/// failures are surfaced immediately.
const VISUAL_STAGGER_MS: [u64; 6] = [480, 740, 1_000, 1_260, 1_520, 1_760];
/// Static running status returned while a fast-finished stage awaits its visual beat.
const RUNNING_STATUS: StageStatus = StageStatus::Running;
/// Tick cadence (~60 fps) while the opening screen is mounted.
pub(crate) const TICK_INTERVAL: Duration = Duration::from_millis(16);

/// Embedded Velum assets layered on top of `gpui_kit_assets::Assets`.
pub(crate) struct VelumAssets;

impl AssetSource for VelumAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            "velum/velum.png" => Ok(Some(Cow::Borrowed(include_bytes!("../assets/velum.png")))),
            "velum/velum.svg" => Ok(Some(Cow::Borrowed(include_bytes!("../assets/velum.svg")))),
            "velum/dashboard/rank_initiate.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/rank_initiate.png"
            )))),
            "velum/dashboard/rank_smith.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/rank_smith.png"
            )))),
            "velum/dashboard/rank_vanguard.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/rank_vanguard.png"
            )))),
            "velum/dashboard/rank_architect.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/rank_architect.png"
            )))),
            "velum/dashboard/rank_warden.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/rank_warden.png"
            )))),
            "velum/dashboard/rank_sovereign.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/rank_sovereign.png"
            )))),
            "velum/dashboard/triad_orchestrator.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/triad_orchestrator.png"
            )))),
            "velum/dashboard/triad_workhorse.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/triad_workhorse.png"
            )))),
            "velum/dashboard/triad_specialist.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/triad_specialist.png"
            )))),
            "velum/dashboard/streak_flame.png" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/dashboard/streak_flame.png"
            )))),
            _ => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit_assets::Assets.list(path)
    }
}

/// Real startup subsystems tracked during application bootstrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub(crate) enum BootStage {
    Shell = 0,
    Backend = 1,
    Workspace = 2,
    Providers = 3,
    Toolchains = 4,
    Beads = 5,
}

impl BootStage {
    pub(crate) const ALL: [BootStage; 6] = [
        Self::Shell,
        Self::Backend,
        Self::Workspace,
        Self::Providers,
        Self::Toolchains,
        Self::Beads,
    ];

    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Shell => "GPU & Shell",
            Self::Backend => "Agent Engine",
            Self::Workspace => "Workspace",
            Self::Providers => "AI Providers",
            Self::Toolchains => "Toolchains",
            Self::Beads => "Beads & Hub",
        }
    }

    pub(crate) const fn active_verb(self) -> &'static str {
        match self {
            Self::Shell => "Initializing DX12 surface & syntax grammars…",
            Self::Backend => "Starting agent engine & restoring preferences…",
            Self::Workspace => "Indexing workspace files & Git branch…",
            Self::Providers => "Discovering installed AI provider CLIs…",
            Self::Toolchains => "Scanning language toolchains & LSP servers…",
            Self::Beads => "Syncing Beads work graph & studio status…",
        }
    }

    pub(crate) const fn weight(self) -> f32 {
        match self {
            Self::Shell => 0.15,
            Self::Backend => 0.30,
            Self::Workspace => 0.20,
            Self::Providers => 0.15,
            Self::Toolchains => 0.10,
            Self::Beads => 0.10,
        }
    }

    pub(crate) const fn required(self) -> bool {
        matches!(self, Self::Shell | Self::Backend)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StageStatus {
    Running,
    Done(String),
    Deferred(String),
    Failed(String),
}

impl StageStatus {
    pub(crate) fn is_settled(&self) -> bool {
        !matches!(self, Self::Running)
    }

    pub(crate) fn detail(&self) -> &str {
        match self {
            Self::Running => "Loading…",
            Self::Done(s) | Self::Deferred(s) | Self::Failed(s) => s.as_str(),
        }
    }
}

#[derive(Clone, Debug)]
struct StageEntry {
    stage: BootStage,
    status: StageStatus,
    settled_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BootPhase {
    Booting,
    Completing { started_at: Instant },
    Exiting { started_at: Instant },
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TickOutcome {
    pub(crate) active: bool,
    pub(crate) entered_exiting: bool,
}

/// Deterministic state machine for VelumCode's startup bootstrap & opening screen.
pub(crate) struct BootstrapState {
    created_at: Instant,
    /// Latched on the second rendered frame (right after Frame 1 finishes DX12
    /// shader compile & swapchain presentation) so cold-start window creation
    /// never burns through the opening animation before the user sees it.
    intro_started_at: Option<Instant>,
    rendered_frames: u8,
    last_tick: Instant,
    phase: BootPhase,
    stages: [StageEntry; 6],
    display_progress: f32,
    skip_requested: bool,
    replay_targets: [Option<(u64, String)>; 6],
    generation: u64,
}

impl BootstrapState {
    pub(crate) fn new() -> Self {
        Self::new_at(Instant::now())
    }

    pub(crate) fn new_at(now: Instant) -> Self {
        Self {
            created_at: now,
            intro_started_at: None,
            rendered_frames: 0,
            last_tick: now,
            phase: BootPhase::Booting,
            stages: BootStage::ALL.map(|stage| StageEntry {
                stage,
                status: StageStatus::Running,
                settled_ms: None,
            }),
            display_progress: 0.0,
            skip_requested: false,
            replay_targets: std::array::from_fn(|_| None),
            generation: 1,
        }
    }

    /// Marks that `Workspace::render` painted a frame of the bootstrap screen.
    /// Frame 1 draws `t = 0.0` while DX12 compiles shaders and presents the
    /// window; Frame 2 latches the visible animation clock so 0ms of the intro
    /// choreography is lost to cold-start window creation.
    pub(crate) fn mark_frame_rendered(&mut self) {
        self.mark_frame_rendered_at(Instant::now());
    }

    pub(crate) fn mark_frame_rendered_at(&mut self, now: Instant) {
        if !self.is_active() || self.intro_started_at.is_some() {
            return;
        }
        self.rendered_frames = self.rendered_frames.saturating_add(1);
        if self.rendered_frames >= 2 {
            self.intro_started_at = Some(now);
            self.last_tick = now;
        }
    }

    /// Replays the opening animation using live telemetry snapshots from the
    /// already-hydrated workspace (triggered via Command Palette).
    pub(crate) fn start_replay(&mut self, details: [String; 6]) {
        self.start_replay_at(Instant::now(), details);
    }

    pub(crate) fn start_replay_at(&mut self, now: Instant, details: [String; 6]) {
        self.created_at = now;
        self.intro_started_at = Some(now);
        self.rendered_frames = 2;
        self.last_tick = now;
        self.phase = BootPhase::Booting;
        self.display_progress = 0.0;
        self.skip_requested = false;
        self.generation = self.generation.wrapping_add(1);
        self.stages = BootStage::ALL.map(|stage| StageEntry {
            stage,
            status: StageStatus::Running,
            settled_ms: None,
        });
        let mut iter = details.into_iter();
        self.replay_targets = std::array::from_fn(|idx| {
            let detail = iter.next().unwrap_or_else(|| "Ready".into());
            Some((VISUAL_STAGGER_MS[idx], detail))
        });
    }

    pub(crate) fn is_active(&self) -> bool {
        !matches!(self.phase, BootPhase::Done)
    }

    pub(crate) fn phase(&self) -> BootPhase {
        self.phase
    }

    /// Visible elapsed duration since the opening screen actually appeared on screen.
    pub(crate) fn elapsed(&self, now: Instant) -> Duration {
        match self.intro_started_at {
            Some(start) => now.saturating_duration_since(start),
            None => Duration::ZERO,
        }
    }

    fn created_elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.created_at)
    }

    pub(crate) fn complete_stage(&mut self, stage: BootStage, detail: impl Into<String>) {
        self.complete_stage_at(stage, detail, Instant::now());
    }

    pub(crate) fn complete_stage_at(
        &mut self,
        stage: BootStage,
        detail: impl Into<String>,
        now: Instant,
    ) {
        let entry = &mut self.stages[stage.index()];
        let detail = detail.into();
        if matches!(
            entry.status,
            StageStatus::Running | StageStatus::Deferred(_)
        ) {
            entry.settled_ms =
                Some(now.saturating_duration_since(self.created_at).as_millis() as u64);
        }
        entry.status = StageStatus::Done(detail);
    }

    pub(crate) fn fail_stage(&mut self, stage: BootStage, error: impl Into<String>) {
        self.fail_stage_at(stage, error, Instant::now());
    }

    pub(crate) fn fail_stage_at(
        &mut self,
        stage: BootStage,
        error: impl Into<String>,
        now: Instant,
    ) {
        let entry = &mut self.stages[stage.index()];
        entry.settled_ms = Some(now.saturating_duration_since(self.created_at).as_millis() as u64);
        entry.status = StageStatus::Failed(error.into());
    }

    pub(crate) fn backend_error(&self) -> Option<&str> {
        match &self.stages[BootStage::Backend.index()].status {
            StageStatus::Failed(err) => Some(err.as_str()),
            _ => None,
        }
    }

    /// Returns the visually-paced status of stage `idx` at `now`.
    /// Real failures always surface immediately; completed stages reveal on or
    /// after their visual beat so fast launches visibly sweep through all 6 tiles.
    fn visible_stage_status(&self, idx: usize, now: Instant) -> &StageStatus {
        let entry = &self.stages[idx];
        if matches!(
            self.phase,
            BootPhase::Completing { .. } | BootPhase::Exiting { .. } | BootPhase::Done
        ) || matches!(entry.status, StageStatus::Failed(_) | StageStatus::Running)
        {
            return &entry.status;
        }
        let visible_ms = self.elapsed(now).as_millis() as u64;
        if visible_ms >= VISUAL_STAGGER_MS[idx] {
            &entry.status
        } else {
            &RUNNING_STATUS
        }
    }

    /// True once the user can skip straight into the workspace.
    pub(crate) fn can_skip_at(&self, now: Instant) -> bool {
        if !matches!(
            self.phase,
            BootPhase::Booting | BootPhase::Completing { .. }
        ) {
            return false;
        }
        let backend_settled = self.stages[BootStage::Backend.index()].status.is_settled();
        backend_settled || self.elapsed(now).as_millis() as u64 >= 550
    }

    /// Requests an early exit to the workspace (via `Esc`, `Space`, `Enter`, or Skip button).
    pub(crate) fn request_skip_at(&mut self, now: Instant) -> bool {
        match self.phase {
            BootPhase::Done | BootPhase::Exiting { .. } => false,
            BootPhase::Completing { .. } => {
                self.display_progress = 1.0;
                self.phase = BootPhase::Exiting { started_at: now };
                true
            }
            BootPhase::Booting => {
                self.skip_requested = true;
                if self.can_skip_at(now) {
                    self.defer_running_soft_stages(now);
                    self.phase = BootPhase::Exiting { started_at: now };
                    true
                } else {
                    false
                }
            }
        }
    }

    fn defer_running_soft_stages(&mut self, now: Instant) {
        let elapsed_ms = now.saturating_duration_since(self.created_at).as_millis() as u64;
        for entry in &mut self.stages {
            if !entry.stage.required() && matches!(entry.status, StageStatus::Running) {
                entry.status = StageStatus::Deferred("Background".into());
                entry.settled_ms = Some(elapsed_ms);
            }
        }
    }

    /// Computes the true weighted progress `[0.0, 1.0]` including smooth creep
    /// for in-flight stages so the radial dial and gauge remain responsive.
    pub(crate) fn target_progress_at(&self, now: Instant) -> f32 {
        if matches!(
            self.phase,
            BootPhase::Completing { .. } | BootPhase::Exiting { .. } | BootPhase::Done
        ) {
            return 1.0;
        }
        if self.intro_started_at.is_none() {
            return 0.0;
        }
        let secs = self.elapsed(now).as_secs_f32();
        let creep = 1.0 - (-secs / 0.75).exp();
        let mut total = 0.0_f32;
        for (idx, entry) in self.stages.iter().enumerate() {
            let w = entry.stage.weight();
            match self.visible_stage_status(idx, now) {
                StageStatus::Done(_) | StageStatus::Deferred(_) => total += w,
                StageStatus::Failed(_) => total += w * 0.5,
                StageStatus::Running => total += w * 0.50 * creep,
            }
        }
        // Hold just under 100% until we formally enter `Completing`.
        total.clamp(0.0, 0.96)
    }

    /// Advances replay milestones, smoothed display progress, and phase transitions.
    pub(crate) fn tick(&mut self, now: Instant) -> TickOutcome {
        if matches!(self.phase, BootPhase::Done) {
            return TickOutcome {
                active: false,
                entered_exiting: false,
            };
        }

        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.0, 0.1);
        self.last_tick = now;

        let visible_ms = self.elapsed(now).as_millis() as u64;
        let total_ms = self.created_elapsed(now).as_millis() as u64;

        // Drive staggered replay stage check-offs if in replay mode.
        for idx in 0..self.replay_targets.len() {
            if let Some((target_ms, _)) = &self.replay_targets[idx] {
                if visible_ms >= *target_ms {
                    if let Some((_, detail)) = self.replay_targets[idx].take() {
                        self.complete_stage_at(BootStage::ALL[idx], detail, now);
                    }
                }
            }
        }

        let mut entered_exiting = false;

        match self.phase {
            BootPhase::Booting => {
                let backend_status = &self.stages[BootStage::Backend.index()].status;
                let backend_failed = matches!(backend_status, StageStatus::Failed(_));
                let backend_done = matches!(backend_status, StageStatus::Done(_));
                let all_settled = self.stages.iter().all(|s| s.status.is_settled());

                if self.skip_requested && (backend_done || backend_failed || visible_ms >= 550) {
                    self.defer_running_soft_stages(now);
                    self.phase = BootPhase::Exiting { started_at: now };
                    entered_exiting = true;
                } else if !backend_failed {
                    if total_ms >= HARD_TIMEOUT_MS && !backend_done {
                        self.stages[BootStage::Backend.index()].status =
                            StageStatus::Deferred("Starting in background".into());
                        self.defer_running_soft_stages(now);
                        self.phase = BootPhase::Completing { started_at: now };
                    } else if self.intro_started_at.is_some()
                        && backend_done
                        && visible_ms >= MIN_INTRO_MS
                        && (all_settled || visible_ms >= SOFT_WAIT_CAP_MS)
                    {
                        self.defer_running_soft_stages(now);
                        self.phase = BootPhase::Completing { started_at: now };
                    }
                }
            }
            BootPhase::Completing { started_at } => {
                if now.saturating_duration_since(started_at).as_millis() as u64 >= COMPLETE_HOLD_MS
                {
                    self.phase = BootPhase::Exiting { started_at: now };
                    entered_exiting = true;
                }
            }
            BootPhase::Exiting { started_at } => {
                if now.saturating_duration_since(started_at).as_millis() as u64 >= EXIT_DURATION_MS
                {
                    self.phase = BootPhase::Done;
                }
            }
            BootPhase::Done => {}
        }

        let target = self.target_progress_at(now);
        let rate = if matches!(self.phase, BootPhase::Completing { .. }) {
            14.0
        } else {
            5.2
        };
        let alpha = 1.0 - (-dt * rate).exp();
        let next = self.display_progress + (target - self.display_progress) * alpha;
        self.display_progress = next.max(self.display_progress).clamp(0.0, 1.0);
        if matches!(self.phase, BootPhase::Exiting { .. } | BootPhase::Done) {
            self.display_progress = 1.0;
        }

        TickOutcome {
            active: self.is_active(),
            entered_exiting,
        }
    }

    pub(crate) fn display_progress(&self) -> f32 {
        self.display_progress
    }

    /// Returns `0.0` before exit, `0.0..=1.0` during the curtain reveal, `1.0` once done.
    pub(crate) fn exit_progress(&self, now: Instant) -> f32 {
        match self.phase {
            BootPhase::Booting | BootPhase::Completing { .. } => 0.0,
            BootPhase::Exiting { started_at } => {
                let ms = now.saturating_duration_since(started_at).as_secs_f32() * 1000.0;
                (ms / EXIT_DURATION_MS as f32).clamp(0.0, 1.0)
            }
            BootPhase::Done => 1.0,
        }
    }

    pub(crate) fn active_status_line_at(&self, now: Instant) -> &'static str {
        if self.backend_error().is_some() {
            return "Agent backend reported a startup error";
        }
        if matches!(
            self.phase,
            BootPhase::Completing { .. } | BootPhase::Exiting { .. } | BootPhase::Done
        ) {
            return "Workspace ready";
        }
        for (idx, entry) in self.stages.iter().enumerate() {
            if matches!(self.visible_stage_status(idx, now), StageStatus::Running) {
                return entry.stage.active_verb();
            }
        }
        "Finalizing workspace…"
    }

    pub(crate) fn settled_count_at(&self, now: Instant) -> usize {
        (0..self.stages.len())
            .filter(|&idx| self.visible_stage_status(idx, now).is_settled())
            .count()
    }
}

pub(crate) fn format_toolchains_summary(list: &[crate::toolchains::ToolchainStatus]) -> String {
    let detected: Vec<&str> = list
        .iter()
        .filter(|t| t.detected_in_workspace)
        .map(|t| t.spec.name)
        .collect();
    if detected.is_empty() {
        return "36 grammars".into();
    }
    if detected.len() > 2 {
        format!("{} +{}", detected[..2].join(" · "), detected.len() - 2)
    } else {
        detected.join(" · ")
    }
}

pub(crate) fn format_beads_summary(snapshot: Option<&serde_json::Value>) -> String {
    let Some(snap) = snapshot else {
        return "Standby".into();
    };
    let prime = &snap["prime"];
    let initialized = prime["initialized"]
        .as_bool()
        .or_else(|| snap["initialized"].as_bool())
        .unwrap_or(false);
    if !initialized {
        return "Standby".into();
    }
    let counts = if prime["counts"].is_object() {
        &prime["counts"]
    } else {
        &snap["counts"]
    };
    let total = counts["total"].as_u64().unwrap_or(0);
    let memories = counts["memories"].as_u64().unwrap_or(0);
    format!("{total} beads · {memories} mem")
}

impl Workspace {
    /// Spawns (or replaces) the 60fps bootstrap animation pump. Automatically
    /// terminates as soon as `BootPhase::Done` is reached so idle GPU stays 0%.
    pub(crate) fn start_bootstrap_ticker(&mut self, cx: &mut Context<Self>) {
        self._bootstrap_tick = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(TICK_INTERVAL).await;
            let keep_going = this.update(cx, |this, cx| {
                let outcome = this.bootstrap.tick(Instant::now());
                if outcome.entered_exiting {
                    this.view_gen = this.view_gen.wrapping_add(1);
                }
                cx.notify();
                if !outcome.active {
                    this._bootstrap_tick = None;
                }
                outcome.active
            });
            match keep_going {
                Ok(true) => {}
                _ => break,
            }
        }));
    }

    /// Replays the opening animation using live details from the active session.
    pub(crate) fn replay_opening_animation(&mut self, cx: &mut Context<Self>) {
        let ext_count = self.installed_extensions.len();
        let shell_detail = if ext_count > 0 {
            format!("DX12 · {ext_count} ext")
        } else {
            "DX12 · 36 grammars".into()
        };
        let theme_label = self.theme.label();
        let open_tabs = self.editor.read(cx).open_tab_paths().len()
            + self.editor_split.read(cx).open_tab_paths().len();
        let backend_detail = if open_tabs > 0 {
            format!("{theme_label} · {open_tabs} tabs")
        } else {
            format!("{theme_label} · Ready")
        };
        let ws_detail = match (self.branch.is_empty(), self.workspace_files.len()) {
            (false, n) if n > 0 => format!("{} · {} files", self.branch, n),
            (false, _) => self.branch.clone(),
            (true, n) if n > 0 => format!("{n} files"),
            (true, _) => folder_name(&self.workspace_path()),
        };
        let providers_detail = match &self.provider_list {
            Some(list) => {
                let found = list.iter().filter(|p| p.installed).count();
                format!("{found}/{} CLIs ready", list.len())
            }
            None => "Ready".into(),
        };
        let tc_detail = format_toolchains_summary(&self.toolchains);
        let beads_detail = format_beads_summary(self.beads_hub.snapshot.as_ref());
        self.bootstrap.start_replay([
            shell_detail,
            backend_detail,
            ws_detail,
            providers_detail,
            tc_detail,
            beads_detail,
        ]);
        self.start_bootstrap_ticker(cx);
        cx.notify();
    }

    /// Skips or dismisses the active bootstrap screen if permitted.
    pub(crate) fn skip_bootstrap(&mut self, cx: &mut Context<Self>) {
        if self.bootstrap.request_skip_at(Instant::now()) {
            self.view_gen = self.view_gen.wrapping_add(1);
            cx.notify();
        }
    }

    /// Renders the full-window DX12 Satin Obsidian opening animation & bootstrap
    /// loading screen while `bootstrap.is_active()`.
    pub(crate) fn bootstrap_overlay(&self, _window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.bootstrap.is_active() {
            return div().into_any_element();
        }

        let now = Instant::now();
        let elapsed_s = self.bootstrap.elapsed(now).as_secs_f32();
        let exit_t = self.bootstrap.exit_progress(now);
        let exit_ease = motion::ease_out_cubic(exit_t);
        let overlay_opacity = (1.0 - exit_ease).clamp(0.0, 1.0);
        let lift_px = motion::lerp(0.0, -22.0, motion::ease_out_expo(exit_t));

        // Choreographed entrance fractions for emblem -> wordmark -> telemetry card.
        let emblem_spring = motion::spring_settle(0.80, 10.5)((elapsed_s / 0.56).clamp(0.0, 1.0));
        let emblem_alpha = motion::ease_out_cubic((elapsed_s / 0.34).clamp(0.0, 1.0));
        let title_t = motion::ease_out_expo(((elapsed_s - 0.14) / 0.42).clamp(0.0, 1.0));
        let card_t = motion::ease_out_expo(((elapsed_s - 0.24) / 0.44).clamp(0.0, 1.0));

        let progress = self.bootstrap.display_progress();
        let pct = (progress * 100.0).round() as u32;
        let is_completing = matches!(
            self.bootstrap.phase(),
            BootPhase::Completing { .. } | BootPhase::Exiting { .. }
        );
        let backend_err = self.bootstrap.backend_error().map(str::to_owned);
        let has_err = backend_err.is_some();

        let accent = if has_err {
            c::red()
        } else if is_completing {
            c::green()
        } else {
            c::accent()
        };

        // Subtle drifting ambient DX12 light beam across the obsidian stage.
        let beam_x = 0.22 + 0.56 * motion::ease_out_cubic((elapsed_s / 2.4).clamp(0.0, 1.0));
        let can_skip = self.bootstrap.can_skip_at(now);
        let workspace_name = folder_name(&self.workspace_path());
        let version = env!("CARGO_PKG_VERSION");
        let gen = self.bootstrap.generation;

        // Build the 2x3 compact subsystem telemetry tiles.
        let stage_tile = |entry: &StageEntry, idx: usize| -> AnyElement {
            let row_t = motion::ease_out_expo(
                ((elapsed_s - (0.30 + idx as f32 * 0.045)) / 0.32).clamp(0.0, 1.0),
            );
            let status = self.bootstrap.visible_stage_status(idx, now);
            let (status_col, icon_el): (Hsla, AnyElement) = match status {
                StageStatus::Done(_) => (
                    c::green(),
                    Icon::new(IconName::CircleCheck)
                        .size(px(12.))
                        .text_color(c::green())
                        .into_any_element(),
                ),
                StageStatus::Deferred(_) => (
                    c::text_subtle(),
                    Icon::new(IconName::CircleCheck)
                        .size(px(12.))
                        .text_color(c::text_subtle())
                        .into_any_element(),
                ),
                StageStatus::Failed(_) => (
                    c::red(),
                    Icon::new(IconName::CircleX)
                        .size(px(12.))
                        .text_color(c::red())
                        .into_any_element(),
                ),
                StageStatus::Running => (
                    c::accent(),
                    motion::breathe(
                        ("boot-stage-dot", gen.wrapping_mul(16) + idx as u64),
                        div().size(px(7.)).rounded_full().flex_none(),
                        c::accent(),
                        |d, col| d.bg(col),
                    )
                    .into_any_element(),
                ),
            };
            let tile_accent = match status {
                StageStatus::Done(_) => c::green(),
                StageStatus::Failed(_) => c::red(),
                StageStatus::Running => c::accent(),
                StageStatus::Deferred(_) => c::border_strong(),
            };
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .chamfer_tile()
                .border_1()
                .border_color(match status {
                    StageStatus::Running => c::accent().opacity(0.36),
                    StageStatus::Failed(_) => c::red().opacity(0.55),
                    StageStatus::Done(_) => c::green().opacity(0.24),
                    StageStatus::Deferred(_) => c::border().opacity(0.45),
                })
                .bg(HudMaterial::tile(
                    c::surface(),
                    tile_accent,
                    if matches!(status, StageStatus::Running) {
                        0.45
                    } else {
                        0.12
                    },
                    0.0,
                ))
                .opacity(row_t)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            div()
                                .w(px(13.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_none()
                                .child(icon_el),
                        )
                        .child(
                            div()
                                .text_caption()
                                .font_semibold()
                                .text_color(c::text())
                                .truncate()
                                .child(entry.stage.label()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w(px(142.))
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(match status {
                            StageStatus::Done(_) => c::text_muted(),
                            StageStatus::Failed(_) => status_col,
                            StageStatus::Running => c::accent(),
                            StageStatus::Deferred(_) => c::text_subtle(),
                        })
                        .truncate()
                        .child(status.detail().to_owned()),
                )
                .into_any_element()
        };

        let status_label_el: AnyElement = if has_err {
            div()
                .text_meta()
                .font_semibold()
                .text_color(c::red())
                .truncate()
                .child(self.bootstrap.active_status_line_at(now))
                .into_any_element()
        } else if is_completing {
            h_flex()
                .items_center()
                .gap_1p5()
                .child(
                    Icon::new(IconName::CircleCheck)
                        .size(px(13.))
                        .text_color(c::green()),
                )
                .child(
                    div()
                        .text_meta()
                        .font_semibold()
                        .text_color(c::green())
                        .child("Workspace ready"),
                )
                .into_any_element()
        } else {
            ShimmerText::new(self.bootstrap.active_status_line_at(now))
                .text_color(c::text())
                .text_meta()
                .font_medium()
                .truncate()
                .into_any_element()
        };

        v_flex()
            .id(("velum-bootstrap-overlay", gen))
            .absolute()
            .inset_0()
            .overflow_hidden()
            .opacity(overlay_opacity)
            .bg(HudMaterial::stage(c::bg(), accent, 0.92, beam_x))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            // ── Top draggable chrome strip ───────────────────────────────────
            .child(
                h_flex()
                    .id("velum-boot-drag-bar")
                    .w_full()
                    .h(px(38.))
                    .px_4()
                    .items_center()
                    .justify_between()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        cx.stop_propagation();
                        window.start_window_move();
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(6.)).rounded_full().bg(accent))
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child(format!(
                                        "VELUM CODE  //  BOOT {}/6",
                                        self.bootstrap.settled_count_at(now)
                                    )),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .chamfer_badge()
                                    .border_1()
                                    .border_color(c::border().opacity(0.6))
                                    .bg(HudMaterial::badge(c::surface(), accent, 0.25))
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .child(format!("v{version}")),
                            )
                            .when(
                                can_skip
                                    && !matches!(self.bootstrap.phase(), BootPhase::Exiting { .. }),
                                |row| {
                                    row.child(
                                        div()
                                            .id("velum-boot-skip")
                                            .px_2p5()
                                            .py(px(3.))
                                            .chamfer_badge()
                                            .border_1()
                                            .border_color(c::border_strong().opacity(0.75))
                                            .bg(c::element().opacity(0.7))
                                            .cursor_pointer()
                                            .hover(|s| {
                                                s.border_color(c::accent().opacity(0.8))
                                                    .bg(c::element_hover())
                                                    .text_color(c::text())
                                            })
                                            .text_caption()
                                            .font_medium()
                                            .text_color(c::text_muted())
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.skip_bootstrap(cx);
                                            }))
                                            .child("Skip  Esc"),
                                    )
                                },
                            ),
                    ),
            )
            // ── Centered hero emblem + telemetry card ────────────────────────
            .child(
                v_flex()
                    .flex_1()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .px_6()
                    .gap_5()
                    .mt(px(lift_px))
                    // 1. Concentric DX12 Radial Ring Dial + Velum Prism Emblem
                    .child(
                        div()
                            .relative()
                            .size(px(138.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(emblem_alpha)
                            .mt(px(motion::lerp(18.0, 0.0, emblem_spring)))
                            .bg(HudMaterial::ring_dial(
                                c::surface(),
                                accent,
                                progress.max(0.03),
                                0.085,
                            ))
                            .child(
                                div()
                                    .size(px(96.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .border_1()
                                    .border_color(accent.opacity(0.32))
                                    .bg(c::editor_dark().opacity(0.92))
                                    .child(
                                        img("velum/velum.png")
                                            .size(px(58.))
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            ),
                    )
                    // 2. Brand Wordmark & Active Workspace Identity
                    .child(
                        v_flex()
                            .items_center()
                            .gap_1p5()
                            .opacity(title_t)
                            .mt(px(motion::lerp(12.0, 0.0, title_t)))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(26.))
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child("Velum Code"),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .py(px(2.))
                                            .chamfer_badge()
                                            .border_1()
                                            .border_color(accent.opacity(0.6))
                                            .bg(HudMaterial::badge(c::editor_dark(), accent, 0.65))
                                            .font_family(MONO)
                                            .text_caption()
                                            .font_semibold()
                                            .text_color(if c::is_dark() {
                                                c::text()
                                            } else {
                                                accent
                                            })
                                            .child("2.0"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(
                                        Icon::new(IconName::Folder)
                                            .size(px(12.))
                                            .text_color(accent),
                                    )
                                    .child(workspace_name)
                                    .child(div().text_color(c::text_subtle()).child("·"))
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child("DX12 NATIVE"),
                                    ),
                            ),
                    )
                    // 3. Satin Obsidian Bootstrap Telemetry Card
                    .child(
                        v_flex()
                            .w(px(560.))
                            .max_w_full()
                            .p_4()
                            .gap_3()
                            .chamfer_modal()
                            .border_1()
                            .border_color(accent.opacity(if is_completing { 0.55 } else { 0.34 }))
                            .bg(HudMaterial::modal(
                                c::surface(),
                                accent,
                                if is_completing { 0.85 } else { 0.45 },
                                0.0,
                            ))
                            .opacity(card_t)
                            .mt(px(motion::lerp(16.0, 0.0, card_t)))
                            // Status + live percentage & timer
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(div().flex_1().min_w_0().child(status_label_el))
                                    .child(
                                        h_flex()
                                            .flex_none()
                                            .items_center()
                                            .gap_2()
                                            .font_family(MONO)
                                            .child(
                                                div()
                                                    .text_caption()
                                                    .text_color(c::text_subtle())
                                                    .child(format!("{elapsed_s:.2}s")),
                                            )
                                            .child(
                                                div()
                                                    .text_meta()
                                                    .font_semibold()
                                                    .text_color(accent)
                                                    .child(format!("{pct}%")),
                                            ),
                                    ),
                            )
                            // DX12 luminous tip-dot gauge bar
                            .child(
                                div()
                                    .w_full()
                                    .h(px(6.))
                                    .chamfer_gauge()
                                    .border_1()
                                    .border_color(c::border_strong().opacity(0.65))
                                    .bg(HudMaterial::gauge(
                                        c::editor_dark(),
                                        accent,
                                        progress.max(0.02),
                                        24,
                                    )),
                            )
                            // 2x3 Subsystem Checklist Matrix
                            .child(
                                v_flex()
                                    .w_full()
                                    .gap_1p5()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_1p5()
                                            .child(stage_tile(&self.bootstrap.stages[0], 0))
                                            .child(stage_tile(&self.bootstrap.stages[1], 1)),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_1p5()
                                            .child(stage_tile(&self.bootstrap.stages[2], 2))
                                            .child(stage_tile(&self.bootstrap.stages[3], 3)),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_1p5()
                                            .child(stage_tile(&self.bootstrap.stages[4], 4))
                                            .child(stage_tile(&self.bootstrap.stages[5], 5)),
                                    ),
                            )
                            // Actionable recovery bar if the backend failed to boot
                            .when_some(backend_err, |card, err| {
                                card.child(
                                    h_flex()
                                        .w_full()
                                        .mt_1()
                                        .pt_2p5()
                                        .border_t_1()
                                        .border_color(c::red().opacity(0.35))
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_caption()
                                                .text_color(c::red())
                                                .child(err),
                                        )
                                        .child(
                                            HudButton::new("boot-enter-anyway", "Enter Workspace")
                                                .icon(IconName::ArrowRight)
                                                .accent(c::accent())
                                                .primary()
                                                .compact()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.skip_bootstrap(cx);
                                                }))
                                                .build(),
                                        ),
                                )
                            }),
                    ),
            )
            // ── Minimal bottom footer ────────────────────────────────────────
            .child(
                h_flex()
                    .w_full()
                    .px_5()
                    .pb_4()
                    .items_center()
                    .justify_between()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .child(if can_skip {
                        "Press Esc or Space to enter immediately"
                    } else {
                        "Preparing local workspace, LSPs & AI engine…"
                    })
                    .child(
                        div()
                            .font_family(MONO)
                            .text_caption()
                            .text_color(c::text_subtle().opacity(0.8))
                            .child("GPUI · DX12 · DEMAND VSYNC"),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        format_beads_summary, BootPhase, BootStage, BootstrapState, StageStatus, COMPLETE_HOLD_MS,
        EXIT_DURATION_MS, HARD_TIMEOUT_MS, MIN_INTRO_MS, SOFT_WAIT_CAP_MS,
    };

    #[test]
    fn formats_beads_snapshot_from_prime_envelope() {
        let snap = serde_json::json!({
            "prime": {
                "initialized": true,
                "counts": { "total": 14, "memories": 12 }
            }
        });
        assert_eq!(format_beads_summary(Some(&snap)), "14 beads · 12 mem");
        assert_eq!(format_beads_summary(None), "Standby");
    }

    #[test]
    fn stage_weights_sum_to_one() {
        let sum: f32 = BootStage::ALL.iter().map(|s| s.weight()).sum();
        assert!((sum - 1.0).abs() < 1e-5, "weights summed to {sum}");
    }

    #[test]
    fn pre_paint_delay_does_not_consume_visible_intro_duration() {
        let t0 = Instant::now();
        let mut boot = BootstrapState::new_at(t0);

        // All 6 real stages finish before the window has even presented.
        let t_fast = t0 + Duration::from_millis(60);
        for stage in BootStage::ALL {
            boot.complete_stage_at(stage, "Ready", t_fast);
        }

        // Suppose cold-start DX12 shader compile & window show took 1_200ms.
        let t_frame1 = t0 + Duration::from_millis(400);
        boot.mark_frame_rendered_at(t_frame1);
        assert_eq!(boot.elapsed(t_frame1), Duration::ZERO);
        assert_eq!(boot.settled_count_at(t_frame1), 0);

        let t_frame2 = t0 + Duration::from_millis(1_200);
        boot.mark_frame_rendered_at(t_frame2);
        // Right after presentation, visible clock starts at 0ms.
        assert_eq!(boot.elapsed(t_frame2), Duration::ZERO);
        boot.tick(t_frame2 + Duration::from_millis(600));
        assert_eq!(boot.phase(), BootPhase::Booting);
        // Only the first stage beat (480ms) has visually revealed at 600ms.
        assert_eq!(
            boot.settled_count_at(t_frame2 + Duration::from_millis(600)),
            1
        );

        // Once MIN_INTRO_MS elapses *after* t_frame2, transitions cleanly to Completing.
        let t_ready = t_frame2 + Duration::from_millis(MIN_INTRO_MS + 20);
        boot.tick(t_ready);
        assert!(matches!(boot.phase(), BootPhase::Completing { .. }));
        assert_eq!(boot.settled_count_at(t_ready), 6);
    }

    #[test]
    fn normal_boot_respects_min_intro_and_transitions_cleanly_to_done() {
        let t0 = Instant::now();
        let mut boot = BootstrapState::new_at(t0);
        boot.mark_frame_rendered_at(t0);
        boot.mark_frame_rendered_at(t0);
        assert!(boot.is_active());

        // Complete every stage rapidly (at 60ms).
        let t_fast = t0 + Duration::from_millis(60);
        for stage in BootStage::ALL {
            boot.complete_stage_at(stage, "Ready", t_fast);
        }
        // Still inside MIN_INTRO_MS -> stays in Booting (no abrupt flash).
        let o1 = boot.tick(t0 + Duration::from_millis(500));
        assert!(o1.active);
        assert_eq!(boot.phase(), BootPhase::Booting);

        // Once MIN_INTRO_MS elapses -> enters Completing.
        let t_ready = t0 + Duration::from_millis(MIN_INTRO_MS + 20);
        let o2 = boot.tick(t_ready);
        assert!(o2.active);
        assert!(matches!(boot.phase(), BootPhase::Completing { .. }));

        // After COMPLETE_HOLD_MS -> enters Exiting and flags `entered_exiting`.
        let t_exit = t_ready + Duration::from_millis(COMPLETE_HOLD_MS + 10);
        let o3 = boot.tick(t_exit);
        assert!(o3.active);
        assert!(o3.entered_exiting);
        assert!(matches!(boot.phase(), BootPhase::Exiting { .. }));

        // After EXIT_DURATION_MS -> reaches Done and deactivates completely.
        let t_done = t_exit + Duration::from_millis(EXIT_DURATION_MS + 10);
        let o4 = boot.tick(t_done);
        assert!(!o4.active);
        assert_eq!(boot.phase(), BootPhase::Done);
        assert!(!boot.is_active());
        assert_eq!(boot.display_progress(), 1.0);
    }

    #[test]
    fn slow_soft_stages_defer_after_grace_cap_once_backend_ready() {
        let t0 = Instant::now();
        let mut boot = BootstrapState::new_at(t0);
        boot.mark_frame_rendered_at(t0);
        boot.mark_frame_rendered_at(t0);
        boot.complete_stage_at(BootStage::Shell, "DX12", t0);
        boot.complete_stage_at(
            BootStage::Backend,
            "One Dark",
            t0 + Duration::from_millis(120),
        );

        // Past MIN_INTRO_MS, before SOFT_WAIT_CAP_MS -> still waits for soft stages.
        boot.tick(t0 + Duration::from_millis(MIN_INTRO_MS + 100));
        assert_eq!(boot.phase(), BootPhase::Booting);

        // Past SOFT_WAIT_CAP_MS, soft stages defer cleanly and boot completes.
        boot.tick(t0 + Duration::from_millis(SOFT_WAIT_CAP_MS + 50));
        assert!(matches!(boot.phase(), BootPhase::Completing { .. }));
        assert!(matches!(
            boot.stages[BootStage::Providers.index()].status,
            StageStatus::Deferred(_)
        ));
    }

    #[test]
    fn backend_failure_pauses_auto_dismiss_until_user_skips() {
        let t0 = Instant::now();
        let mut boot = BootstrapState::new_at(t0);
        boot.mark_frame_rendered_at(t0);
        boot.mark_frame_rendered_at(t0);
        boot.complete_stage_at(BootStage::Shell, "DX12", t0);
        boot.fail_stage_at(
            BootStage::Backend,
            "Backend crashed",
            t0 + Duration::from_millis(80),
        );

        // Even past hard timeout, failure stays visible so the user sees the error.
        boot.tick(t0 + Duration::from_millis(HARD_TIMEOUT_MS + 500));
        assert_eq!(boot.phase(), BootPhase::Booting);
        assert_eq!(boot.backend_error(), Some("Backend crashed"));

        // Explicit user skip exits cleanly.
        let t_skip = t0 + Duration::from_millis(HARD_TIMEOUT_MS + 600);
        assert!(boot.request_skip_at(t_skip));
        assert!(matches!(boot.phase(), BootPhase::Exiting { .. }));
    }

    #[test]
    fn watchdog_recovers_if_backend_hangs() {
        let t0 = Instant::now();
        let mut boot = BootstrapState::new_at(t0);
        boot.complete_stage_at(BootStage::Shell, "DX12", t0);
        boot.tick(t0 + Duration::from_millis(HARD_TIMEOUT_MS + 10));
        assert!(matches!(boot.phase(), BootPhase::Completing { .. }));
    }

    #[test]
    fn replay_mode_completes_all_stages_and_finishes() {
        let t0 = Instant::now();
        let mut boot = BootstrapState::new_at(t0);
        boot.start_replay_at(
            t0,
            [
                "DX12".into(),
                "One Dark".into(),
                "main".into(),
                "4 CLIs".into(),
                "Rust".into(),
                "12 mem".into(),
            ],
        );
        assert_eq!(boot.settled_count_at(t0), 0);
        let t_mid = t0 + Duration::from_millis(1_100);
        boot.tick(t_mid);
        assert_eq!(boot.settled_count_at(t_mid), 3);
        let t_ready = t0 + Duration::from_millis(MIN_INTRO_MS + 50);
        boot.tick(t_ready);
        assert_eq!(boot.settled_count_at(t_ready), 6);
        assert!(matches!(boot.phase(), BootPhase::Completing { .. }));
    }
}
