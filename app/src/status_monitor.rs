//! Live execution status monitor and phase/timer tracking for agent threads.
//!
//! Tracks what a model is doing in real time (connecting, retrying with live
//! countdown, thinking, running tools with per-tool timers, streaming output,
//! or waiting for user approval/questions) plus elapsed wall-clock & thinking
//! durations, tool counters, token telemetry, and quiet-stream heartbeats.
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::SharedString;

use crate::backend::Snapshot;
use crate::workspace::format_tokens;

/// High-level execution phase of a model turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ModelPhase {
    #[default]
    Idle,
    Connecting,
    Retrying,
    Thinking,
    RunningTools,
    Responding,
    WaitingApproval,
    WaitingQuestion,
    Completed,
    Cancelled,
    Failed,
}

impl ModelPhase {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Connecting
                | Self::Retrying
                | Self::Thinking
                | Self::RunningTools
                | Self::Responding
                | Self::WaitingApproval
                | Self::WaitingQuestion
        )
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }

    /// Compact uppercase badge label shown on the status monitor pill.
    pub fn badge(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Connecting => "CONNECTING",
            Self::Retrying => "RETRYING",
            Self::Thinking => "THINKING",
            Self::RunningTools => "TOOLS",
            Self::Responding => "WRITING",
            Self::WaitingApproval => "APPROVAL",
            Self::WaitingQuestion => "QUESTION",
            Self::Completed => "DONE",
            Self::Cancelled => "STOPPED",
            Self::Failed => "FAILED",
        }
    }

    /// Short title-case label for compact status bars and thread rows.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Connecting => "Connecting",
            Self::Retrying => "Retrying",
            Self::Thinking => "Thinking",
            Self::RunningTools => "Running tools",
            Self::Responding => "Responding",
            Self::WaitingApproval => "Needs approval",
            Self::WaitingQuestion => "Waiting on you",
            Self::Completed => "Completed",
            Self::Cancelled => "Stopped",
            Self::Failed => "Failed",
        }
    }
}

/// One in-flight tool invocation tracked with its own start timestamp.
#[derive(Clone, Debug)]
pub struct ActiveTool {
    pub task_id: String,
    pub name: String,
    pub detail: Option<String>,
    pub started_at: Instant,
}

impl ActiveTool {
    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    pub fn label(&self) -> String {
        match &self.detail {
            Some(detail) if !detail.is_empty() => {
                format!("{} · {}", self.name, clip_line(detail, 56))
            }
            _ => self.name.clone(),
        }
    }
}

/// Retry metadata from provider progress events (HTTP 429 / 5xx backoff).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryInfo {
    pub attempt: Option<u64>,
    pub max_attempts: Option<u64>,
    pub http_status: Option<u64>,
    pub retry_at_unix_ms: Option<u64>,
}

/// Per-thread live model status monitor state.
#[derive(Clone, Debug, Default)]
pub struct RunMonitor {
    pub phase: ModelPhase,
    pub turn_started_at: Option<Instant>,
    pub phase_started_at: Option<Instant>,
    pub last_event_at: Option<Instant>,
    pub final_elapsed: Option<Duration>,
    pub thinking_elapsed: Duration,
    pub thinking_started_at: Option<Instant>,
    pub status_text: SharedString,
    pub detail_text: Option<SharedString>,
    pub active_tools: Vec<ActiveTool>,
    pub completed_tools: usize,
    pub failed_tools: usize,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub reported_elapsed_ms: Option<u64>,
    pub streamed_chars: usize,
    pub retry: Option<RetryInfo>,
    pub expanded: bool,
    pub dismissed: bool,
}

impl RunMonitor {
    /// Optimistically enters the Connecting state as soon as the user submits a turn.
    pub fn begin_connecting(&mut self, provider_label: &str) {
        let now = Instant::now();
        self.phase = ModelPhase::Connecting;
        self.turn_started_at = Some(now);
        self.phase_started_at = Some(now);
        self.last_event_at = Some(now);
        self.final_elapsed = None;
        self.thinking_elapsed = Duration::ZERO;
        self.thinking_started_at = None;
        self.status_text = format!("Connecting to {provider_label}…").into();
        self.detail_text = None;
        self.active_tools.clear();
        self.completed_tools = 0;
        self.failed_tools = 0;
        self.output_tokens = None;
        self.reasoning_tokens = None;
        self.cached_input_tokens = None;
        self.reported_elapsed_ms = None;
        self.streamed_chars = 0;
        self.retry = None;
        self.dismissed = false;
    }

    /// Marks the backend `turn_start` event, preserving the optimistic start timer
    /// if the user just clicked Send.
    pub fn on_turn_start(&mut self, provider_label: &str) {
        let now = Instant::now();
        let continuing_optimistic =
            self.phase == ModelPhase::Connecting && self.turn_started_at.is_some();
        if !continuing_optimistic {
            self.turn_started_at = Some(now);
            self.thinking_elapsed = Duration::ZERO;
            self.thinking_started_at = None;
            self.active_tools.clear();
            self.completed_tools = 0;
            self.failed_tools = 0;
            self.output_tokens = None;
            self.reasoning_tokens = None;
            self.cached_input_tokens = None;
            self.reported_elapsed_ms = None;
            self.streamed_chars = 0;
            self.retry = None;
        }
        self.phase = ModelPhase::Connecting;
        self.phase_started_at = Some(now);
        self.last_event_at = Some(now);
        self.final_elapsed = None;
        self.status_text = format!("Waiting for {provider_label}…").into();
        self.detail_text = None;
        self.dismissed = false;
    }

    /// Updates connection / backoff progress from `ProviderProgress`.
    pub fn on_provider_progress(
        &mut self,
        provider_label: &str,
        phase: &str,
        attempt: Option<u64>,
        max_attempts: Option<u64>,
        http_status: Option<u64>,
        retry_at_unix_ms: Option<u64>,
    ) {
        let now = Instant::now();
        self.last_event_at = Some(now);
        self.ensure_turn_started(now);
        match phase {
            "connecting" => {
                self.pause_thinking(now);
                self.retry = None;
                self.set_phase(ModelPhase::Connecting, now);
                self.status_text = format!("Connecting to {provider_label}…").into();
                self.detail_text = None;
            }
            "retrying" => {
                self.pause_thinking(now);
                self.set_phase(ModelPhase::Retrying, now);
                self.retry = Some(RetryInfo {
                    attempt,
                    max_attempts,
                    http_status,
                    retry_at_unix_ms,
                });
                self.status_text = retry_headline(provider_label, http_status).into();
                self.detail_text = None;
            }
            "connected" => {
                self.retry = None;
                if matches!(self.phase, ModelPhase::Connecting | ModelPhase::Retrying) {
                    self.set_phase(ModelPhase::Thinking, now);
                    self.resume_thinking(now);
                    self.status_text = format!("{provider_label} connected — thinking…").into();
                }
            }
            _ => {}
        }
    }

    /// Applies a fleeting `Activity` status line from the backend.
    pub fn on_activity(&mut self, text: &str) {
        let trimmed = clip_line(text, 96);
        if trimmed.is_empty() {
            return;
        }
        let now = Instant::now();
        self.last_event_at = Some(now);
        self.ensure_turn_started(now);
        self.retry = None;
        if matches!(
            self.phase,
            ModelPhase::Idle | ModelPhase::Connecting | ModelPhase::Retrying
        ) {
            self.set_phase(ModelPhase::Thinking, now);
            self.resume_thinking(now);
        }
        self.status_text = trimmed.into();
    }

    /// Records incoming model reasoning / extended thinking tokens.
    pub fn on_reasoning(&mut self, text: &str) {
        let now = Instant::now();
        self.last_event_at = Some(now);
        self.ensure_turn_started(now);
        self.retry = None;
        if !matches!(
            self.phase,
            ModelPhase::WaitingApproval | ModelPhase::WaitingQuestion
        ) {
            self.set_phase(ModelPhase::Thinking, now);
            self.resume_thinking(now);
        }
        if self.status_text.is_empty()
            || self.status_text.starts_with("Connecting to ")
            || self.status_text.starts_with("Waiting for ")
            || self.status_text.starts_with("Writing response")
            || self.status_text.ends_with("connected — thinking…")
        {
            self.status_text = "Thinking…".into();
        }
        if let Some(snippet) = last_meaningful_line(text, 92) {
            self.detail_text = Some(snippet.into());
        }
    }

    /// Registers a newly started tool execution.
    pub fn on_tool_start(&mut self, task_id: String, name: String, detail: Option<String>) {
        let now = Instant::now();
        self.last_event_at = Some(now);
        self.ensure_turn_started(now);
        self.pause_thinking(now);
        self.retry = None;
        if let Some(existing) = self.active_tools.iter_mut().find(|t| t.task_id == task_id) {
            existing.name = name;
            if detail.as_deref().is_some_and(|d| !d.is_empty()) {
                existing.detail = detail;
            }
        } else {
            self.active_tools.push(ActiveTool {
                task_id,
                name,
                detail,
                started_at: now,
            });
        }
        if !matches!(
            self.phase,
            ModelPhase::WaitingApproval | ModelPhase::WaitingQuestion
        ) {
            self.set_phase(ModelPhase::RunningTools, now);
            self.refresh_tool_headline();
        }
        self.detail_text = None;
    }

    /// Enriches an active tool with detail once its structured input finishes streaming.
    pub fn on_tool_input(&mut self, task_id: &str, detail: Option<&str>) {
        let now = Instant::now();
        self.last_event_at = Some(now);
        if let Some(d) = detail.map(str::trim).filter(|d| !d.is_empty()) {
            if let Some(tool) = self.active_tools.iter_mut().find(|t| t.task_id == task_id) {
                if tool.detail.as_deref().unwrap_or_default().is_empty() {
                    tool.detail = Some(d.to_owned());
                    if self.phase == ModelPhase::RunningTools {
                        self.refresh_tool_headline();
                    }
                }
            }
        }
    }

    /// Records live streaming output from an active tool (e.g. shell stdout).
    pub fn on_tool_delta(&mut self, _task_id: &str, text: &str) {
        self.last_event_at = Some(Instant::now());
        if let Some(snippet) = last_meaningful_line(text, 92) {
            self.detail_text = Some(snippet.into());
        }
    }

    /// Completes a tool call and returns how long that specific tool ran.
    pub fn on_tool_end(&mut self, task_id: &str, failed: bool) -> Option<Duration> {
        let now = Instant::now();
        self.last_event_at = Some(now);
        let elapsed = self
            .active_tools
            .iter()
            .position(|t| t.task_id == task_id)
            .map(|pos| self.active_tools.remove(pos).started_at.elapsed());
        if failed {
            self.failed_tools += 1;
        } else {
            self.completed_tools += 1;
        }
        if !matches!(
            self.phase,
            ModelPhase::WaitingApproval | ModelPhase::WaitingQuestion
        ) {
            if !self.active_tools.is_empty() {
                self.set_phase(ModelPhase::RunningTools, now);
                self.refresh_tool_headline();
            } else {
                self.set_phase(ModelPhase::Thinking, now);
                self.resume_thinking(now);
                self.status_text = "Processing tool results…".into();
                self.detail_text = None;
            }
        }
        elapsed
    }

    /// Records streamed assistant markdown text.
    pub fn on_assistant_delta(&mut self, text: &str) {
        let now = Instant::now();
        self.last_event_at = Some(now);
        self.ensure_turn_started(now);
        self.pause_thinking(now);
        self.retry = None;
        self.streamed_chars += text.chars().count();
        if self.active_tools.is_empty()
            && !matches!(
                self.phase,
                ModelPhase::WaitingApproval | ModelPhase::WaitingQuestion
            )
        {
            self.set_phase(ModelPhase::Responding, now);
            self.status_text = "Writing response…".into();
            self.detail_text = None;
        }
    }

    /// Records per-turn token counters when reported by the backend.
    pub fn on_usage(
        &mut self,
        output_tokens: Option<u64>,
        reasoning_tokens: Option<u64>,
        cached_input_tokens: Option<u64>,
        elapsed_ms: Option<u64>,
    ) {
        self.last_event_at = Some(Instant::now());
        if let Some(out) = output_tokens {
            self.output_tokens = Some(out);
        }
        if let Some(reason) = reasoning_tokens {
            self.reasoning_tokens = Some(reason);
        }
        if let Some(cached) = cached_input_tokens {
            self.cached_input_tokens = Some(cached);
        }
        if let Some(ms) = elapsed_ms.filter(|&v| v > 0) {
            self.reported_elapsed_ms = Some(ms);
        }
    }

    /// Updates waiting status when approval cards or questions arrive or clear.
    pub fn on_interactions(&mut self, snapshot: &Snapshot) {
        let now = Instant::now();
        self.last_event_at = Some(now);
        let pending = snapshot
            .requests
            .iter()
            .find(|r| matches!(r.status.as_str(), "pending" | "submitting"));
        match pending {
            Some(req) if req.kind == "question" => {
                self.pause_thinking(now);
                self.set_phase(ModelPhase::WaitingQuestion, now);
                self.status_text = if req.title.trim().is_empty() {
                    "Waiting for your answer".into()
                } else {
                    format!("Waiting for answer · {}", clip_line(&req.title, 56)).into()
                };
                self.detail_text = None;
            }
            Some(req) => {
                self.pause_thinking(now);
                self.set_phase(ModelPhase::WaitingApproval, now);
                self.status_text = if !req.tool.trim().is_empty() {
                    format!("Approval required · {}", clip_line(&req.tool, 48)).into()
                } else if !req.title.trim().is_empty() {
                    format!("Approval required · {}", clip_line(&req.title, 48)).into()
                } else {
                    "Waiting for tool approval".into()
                };
                self.detail_text = None;
            }
            None => {
                if matches!(
                    self.phase,
                    ModelPhase::WaitingApproval | ModelPhase::WaitingQuestion
                ) {
                    if !self.active_tools.is_empty() {
                        self.set_phase(ModelPhase::RunningTools, now);
                        self.refresh_tool_headline();
                    } else {
                        self.set_phase(ModelPhase::Thinking, now);
                        self.resume_thinking(now);
                        self.status_text = "Continuing…".into();
                    }
                }
            }
        }
    }

    /// Finalizes the turn and freezes the elapsed timer for the completion summary.
    pub fn on_turn_end(&mut self, status: &str, error: Option<&str>) {
        let now = Instant::now();
        self.pause_thinking(now);
        self.final_elapsed = self.turn_started_at.map(|started| started.elapsed());
        self.active_tools.clear();
        self.retry = None;
        self.detail_text = None;
        self.last_event_at = Some(now);
        self.dismissed = false;
        let next = if status == "failed" || error.is_some() {
            ModelPhase::Failed
        } else if status == "cancelled" {
            ModelPhase::Cancelled
        } else {
            ModelPhase::Completed
        };
        self.set_phase(next, now);
        self.status_text = match next {
            ModelPhase::Failed => "Turn failed".into(),
            ModelPhase::Cancelled => "Stopped".into(),
            _ => "Completed".into(),
        };
    }

    /// Live or final wall-clock duration for the current/latest turn.
    pub fn elapsed(&self) -> Duration {
        if self.phase.is_active() {
            self.turn_started_at
                .map_or(Duration::ZERO, |started| started.elapsed())
        } else {
            self.final_elapsed.unwrap_or(Duration::ZERO)
        }
    }

    /// Cumulative time spent in the Thinking phase during this turn.
    pub fn thinking_duration(&self) -> Duration {
        self.thinking_elapsed
            + self
                .thinking_started_at
                .map_or(Duration::ZERO, |started| started.elapsed())
    }

    /// Seconds elapsed since the last backend event arrived.
    pub fn quiet_seconds(&self) -> Option<u64> {
        self.last_event_at.map(|t| t.elapsed().as_secs())
    }

    /// True if a completed/stopped/failed summary pill should be displayed.
    pub fn show_summary(&self) -> bool {
        self.phase.is_terminal() && !self.dismissed && self.final_elapsed.is_some()
    }

    /// Live headline, dynamically incorporating retry countdowns when backing off.
    pub fn live_headline(&self) -> String {
        if self.phase == ModelPhase::Retrying {
            if let Some(retry) = &self.retry {
                let mut parts = vec![self.status_text.to_string()];
                if let Some(secs) = retry_remaining_secs(retry.retry_at_unix_ms, unix_now_ms()) {
                    parts.push(format!("in {secs}s"));
                }
                if let Some(attempt) = retry.attempt {
                    match retry.max_attempts {
                        Some(max) => parts.push(format!("({attempt}/{max})")),
                        None => parts.push(format!("(attempt {attempt})")),
                    }
                }
                return parts.join(" ");
            }
        }
        if self.status_text.is_empty() {
            format!("{}…", self.phase.short_label())
        } else {
            self.status_text.to_string()
        }
    }

    /// Concise secondary line shown under the active headline while collapsed.
    pub fn live_subline(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(detail) = &self.detail_text {
            if !detail.is_empty() {
                parts.push(detail.to_string());
            }
        } else if self.phase == ModelPhase::RunningTools && self.active_tools.len() > 1 {
            let names: Vec<String> = self
                .active_tools
                .iter()
                .take(3)
                .map(|t| format!("{} {}", t.name, format_elapsed_live(t.elapsed())))
                .collect();
            parts.push(names.join(" · "));
        }
        let total_done = self.completed_tools + self.failed_tools;
        if total_done > 0 {
            let tool_word = if total_done == 1 { "tool" } else { "tools" };
            if self.failed_tools > 0 {
                parts.push(format!(
                    "{total_done} {tool_word} ({} failed)",
                    self.failed_tools
                ));
            } else {
                parts.push(format!("{total_done} {tool_word} done"));
            }
        }
        if let Some(out) = self.output_tokens.filter(|n| *n > 0) {
            parts.push(format!("{} out", format_tokens(out)));
        } else if self.streamed_chars >= 80 {
            let approx_tokens = (self.streamed_chars / 4) as u64;
            parts.push(format!("~{} tok", format_tokens(approx_tokens)));
        }
        if let Some(quiet) = self.quiet_seconds() {
            if self.phase.is_active()
                && !matches!(
                    self.phase,
                    ModelPhase::WaitingApproval
                        | ModelPhase::WaitingQuestion
                        | ModelPhase::Retrying
                )
                && quiet >= 12
            {
                parts.push(format!("last update {quiet}s ago"));
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" · "))
        }
    }

    /// Concise summary line shown once a turn finishes.
    pub fn completion_summary(&self) -> String {
        let mut parts = vec![format!(
            "{} in {}",
            self.phase.short_label(),
            format_duration_compact(self.elapsed())
        )];
        let thinking = self.thinking_duration();
        if thinking >= Duration::from_secs(1) {
            parts.push(format!("thought {}", format_duration_compact(thinking)));
        }
        let total_tools = self.completed_tools + self.failed_tools;
        if total_tools > 0 {
            let word = if total_tools == 1 { "tool" } else { "tools" };
            if self.failed_tools > 0 {
                parts.push(format!(
                    "{total_tools} {word} ({} failed)",
                    self.failed_tools
                ));
            } else {
                parts.push(format!("{total_tools} {word}"));
            }
        }
        if let Some(out) = self.output_tokens.filter(|n| *n > 0) {
            let elapsed_ms = self
                .reported_elapsed_ms
                .unwrap_or_else(|| self.elapsed().as_millis() as u64);
            if elapsed_ms >= 250 {
                let tps = (out as f64) / (elapsed_ms as f64 / 1000.0);
                parts.push(format!("{} tok ({:.0} tok/s)", format_tokens(out), tps));
            } else {
                parts.push(format!("{} tok", format_tokens(out)));
            }
        }
        if let Some(cached) = self.cached_input_tokens.filter(|n| *n >= 1000) {
            parts.push(format!("{} cached", format_tokens(cached)));
        }
        parts.join(" · ")
    }

    /// Compact toolbar / status-bar label, e.g. `"Thinking · 12s"` or `"Tools (2) · 18s"`.
    pub fn compact_label(&self) -> String {
        let timer = format_elapsed_live(self.elapsed());
        let phase_text = match self.phase {
            ModelPhase::RunningTools if self.active_tools.len() > 1 => {
                format!("Tools ({})", self.active_tools.len())
            }
            ModelPhase::RunningTools => self
                .active_tools
                .first()
                .map(|t| clip_line(&t.name, 22))
                .unwrap_or_else(|| "Tool".into()),
            other => other.short_label().to_owned(),
        };
        format!("{phase_text} · {timer}")
    }

    fn ensure_turn_started(&mut self, now: Instant) {
        if self.turn_started_at.is_none() || self.phase.is_terminal() {
            self.turn_started_at = Some(now);
            self.final_elapsed = None;
            self.dismissed = false;
        }
    }

    fn set_phase(&mut self, next: ModelPhase, now: Instant) {
        if self.phase != next {
            self.phase = next;
            self.phase_started_at = Some(now);
        }
    }

    fn resume_thinking(&mut self, now: Instant) {
        if self.thinking_started_at.is_none() {
            self.thinking_started_at = Some(now);
        }
    }

    fn pause_thinking(&mut self, now: Instant) {
        if let Some(started) = self.thinking_started_at.take() {
            self.thinking_elapsed += now.saturating_duration_since(started);
        }
    }

    fn refresh_tool_headline(&mut self) {
        match self.active_tools.as_slice() {
            [] => {}
            [single] => {
                self.status_text = format!("Running {}", single.label()).into();
            }
            many => {
                let first = &many[0].name;
                self.status_text = format!("Running {} tools · {}, …", many.len(), first).into();
            }
        }
    }
}

/// Formats a live running timer (`0.4s`, `4.2s`, `14s`, `1m 05s`, `1h 02m`).
pub fn format_elapsed_live(duration: Duration) -> String {
    let millis = duration.as_millis();
    let secs = duration.as_secs();
    if secs < 10 {
        let tenths = (millis / 100) % 10;
        format!("{secs}.{tenths}s")
    } else if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// Formats a completed duration (`420ms`, `2.3s`, `18s`, `1m 12s`).
pub fn format_duration_compact(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1000 {
        format!("{millis}ms")
    } else {
        format_elapsed_live(duration)
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    format_duration_compact(Duration::from_millis(ms))
}

fn retry_headline(provider_label: &str, http_status: Option<u64>) -> String {
    match http_status {
        Some(401) => format!("{provider_label} sign-in rejected (HTTP 401)"),
        Some(403) => format!("{provider_label} denied request (HTTP 403)"),
        Some(429) => format!("{provider_label} rate limited (HTTP 429) — retrying"),
        Some(code @ 500..=599) => format!("{provider_label} unavailable (HTTP {code}) — retrying"),
        Some(code) => format!("{provider_label} failed (HTTP {code}) — retrying"),
        None => format!("{provider_label} interrupted — retrying"),
    }
}

pub fn retry_remaining_secs(retry_at_unix_ms: Option<u64>, now_unix_ms: u64) -> Option<u64> {
    let target = retry_at_unix_ms?;
    let diff = target.saturating_sub(now_unix_ms);
    (diff > 0).then(|| diff.div_ceil(1000))
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn clip_line(text: &str, max_chars: usize) -> String {
    let single = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    let mut chars = single.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn last_meaningful_line(text: &str, max_chars: usize) -> Option<String> {
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    let mut chars = line.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    Some(if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Request;

    #[test]
    fn formats_live_and_compact_durations() {
        assert_eq!(format_elapsed_live(Duration::from_millis(0)), "0.0s");
        assert_eq!(format_elapsed_live(Duration::from_millis(450)), "0.4s");
        assert_eq!(format_elapsed_live(Duration::from_millis(4_250)), "4.2s");
        assert_eq!(format_elapsed_live(Duration::from_secs(14)), "14s");
        assert_eq!(format_elapsed_live(Duration::from_secs(65)), "1m 05s");
        assert_eq!(format_elapsed_live(Duration::from_secs(3725)), "1h 02m");

        assert_eq!(format_duration_compact(Duration::from_millis(320)), "320ms");
        assert_eq!(format_duration_compact(Duration::from_millis(2400)), "2.4s");
        assert_eq!(format_duration_compact(Duration::from_secs(75)), "1m 15s");
    }

    #[test]
    fn transitions_across_full_turn_lifecycle() {
        let mut m = RunMonitor::default();
        assert_eq!(m.phase, ModelPhase::Idle);

        m.begin_connecting("Claude");
        assert_eq!(m.phase, ModelPhase::Connecting);
        assert!(m.phase.is_active());
        assert_eq!(m.status_text.as_ref(), "Connecting to Claude…");

        m.on_turn_start("Claude");
        assert_eq!(m.phase, ModelPhase::Connecting);
        assert!(m.turn_started_at.is_some());

        m.on_reasoning("Let me inspect app/src/main.rs first.");
        assert_eq!(m.phase, ModelPhase::Thinking);
        assert_eq!(
            m.detail_text.as_deref(),
            Some("Let me inspect app/src/main.rs first.")
        );

        m.on_tool_start(
            "t1".into(),
            "read_file".into(),
            Some("app/src/main.rs".into()),
        );
        assert_eq!(m.phase, ModelPhase::RunningTools);
        assert_eq!(m.active_tools.len(), 1);
        assert!(m.status_text.contains("read_file"));

        let dur = m.on_tool_end("t1", false);
        assert!(dur.is_some());
        assert_eq!(m.completed_tools, 1);
        assert_eq!(m.phase, ModelPhase::Thinking);

        m.on_assistant_delta("Here is the fix.");
        assert_eq!(m.phase, ModelPhase::Responding);
        assert_eq!(m.streamed_chars, 16);

        m.on_usage(Some(540), Some(120), Some(4_200), Some(3_200));
        assert_eq!(m.output_tokens, Some(540));
        assert_eq!(m.cached_input_tokens, Some(4_200));

        m.on_turn_end("completed", None);
        assert_eq!(m.phase, ModelPhase::Completed);
        assert!(!m.phase.is_active());
        assert!(m.show_summary());
        let summary = m.completion_summary();
        assert!(summary.contains("Completed in "));
        assert!(summary.contains("1 tool"));
        assert!(summary.contains("540 tok"));
        assert!(summary.contains("tok/s"));
        assert!(summary.contains("4.2k cached"));
    }

    #[test]
    fn tracks_retry_countdown_and_approval_wait() {
        let mut m = RunMonitor::default();
        m.begin_connecting("Muse");
        m.on_provider_progress(
            "Muse",
            "retrying",
            Some(2),
            Some(10),
            Some(429),
            Some(15_000),
        );
        assert_eq!(m.phase, ModelPhase::Retrying);
        assert_eq!(retry_remaining_secs(Some(15_000), 10_200), Some(5));
        assert_eq!(retry_remaining_secs(Some(10_000), 10_200), None);

        let pending = Snapshot {
            generation: "g1".into(),
            revision: 1,
            active: true,
            requests: vec![Request {
                id: "r1".into(),
                revision: 1,
                kind: "approval".into(),
                status: "pending".into(),
                tool: "run_command".into(),
                title: "Approve shell command".into(),
                details: String::new(),
                choices: Vec::new(),
                questions: Vec::new(),
                message: None,
                source: None,
            }],
        };
        m.on_interactions(&pending);
        assert_eq!(m.phase, ModelPhase::WaitingApproval);
        assert!(m.status_text.contains("run_command"));

        m.on_interactions(&Snapshot::default());
        assert_eq!(m.phase, ModelPhase::Thinking);
    }
}
