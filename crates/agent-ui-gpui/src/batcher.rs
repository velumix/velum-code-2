//! 16 ms frame-coalesced delta batching and incremental Markdown/code/diff block
//! parsing so high-frequency token streaming (500+ tok/s) never exceeds the
//! 8.3 ms (120 Hz) GPUI frame budget.

use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_core::{AgentEvent, TurnId};

/// Default vsync-aligned coalescing interval (60 Hz = 16 ms).
pub const DEFAULT_COALESCE_INTERVAL: Duration = Duration::from_millis(16);

/// Outcome returned when feeding an [`AgentEvent`] into [`DeltaBatcher`].
#[derive(Debug, Clone, PartialEq)]
pub enum BatchAction {
    /// Delta was appended to the staging buffer; wait for the 16 ms timer flush.
    Buffered,
    /// Discrete event (or turn switch) requires immediate UI flush in causal order.
    FlushImmediate(Vec<AgentEvent>),
}

/// Coalesces rapid `MessageDelta` and `ReasoningDelta` chunks into frame-aligned
/// batches while letting discrete lifecycle/approval events flush immediately.
#[derive(Debug)]
pub struct DeltaBatcher {
    interval: Duration,
    staged_turn: Option<TurnId>,
    staged_reasoning: String,
    staged_message: String,
    last_flush: Instant,
    raw_deltas_received: u64,
    flushes_emitted: u64,
}

impl Default for DeltaBatcher {
    fn default() -> Self {
        Self::new(DEFAULT_COALESCE_INTERVAL)
    }
}

impl DeltaBatcher {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            staged_turn: None,
            staged_reasoning: String::new(),
            staged_message: String::new(),
            last_flush: Instant::now(),
            raw_deltas_received: 0,
            flushes_emitted: 0,
        }
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub fn has_pending(&self) -> bool {
        !self.staged_reasoning.is_empty() || !self.staged_message.is_empty()
    }

    pub fn raw_deltas_received(&self) -> u64 {
        self.raw_deltas_received
    }

    pub fn flushes_emitted(&self) -> u64 {
        self.flushes_emitted
    }

    /// Returns true when pending deltas exist and the coalescing interval has elapsed.
    pub fn should_flush(&self, now: Instant) -> bool {
        self.has_pending() && now.saturating_duration_since(self.last_flush) >= self.interval
    }

    /// Feeds one event into the batcher.
    ///
    /// Text deltas buffer in place (`BatchAction::Buffered`), while discrete
    /// events (`ToolCallRequested`, `TurnCompleted`, `Error`, etc.) flush any
    /// staged deltas first so ordering is strictly preserved.
    pub fn push(&mut self, event: AgentEvent) -> BatchAction {
        match event {
            AgentEvent::ReasoningDelta { turn_id, text } => {
                if text.is_empty() {
                    return BatchAction::Buffered;
                }
                self.raw_deltas_received += 1;
                if self.staged_turn.as_ref().is_some_and(|t| t != &turn_id) {
                    let mut flushed = self.drain_staged();
                    self.staged_turn = Some(turn_id);
                    self.staged_reasoning.push_str(&text);
                    flushed.extend(self.drain_staged());
                    return BatchAction::FlushImmediate(flushed);
                }
                // Preserve strict interleaving if message text was already staged
                // before switching back to reasoning.
                if !self.staged_message.is_empty() {
                    let flushed = self.drain_staged();
                    self.staged_turn = Some(turn_id);
                    self.staged_reasoning.push_str(&text);
                    return BatchAction::FlushImmediate(flushed);
                }
                self.staged_turn = Some(turn_id);
                self.staged_reasoning.push_str(&text);
                BatchAction::Buffered
            }
            AgentEvent::MessageDelta { turn_id, text } => {
                if text.is_empty() {
                    return BatchAction::Buffered;
                }
                self.raw_deltas_received += 1;
                if self.staged_turn.as_ref().is_some_and(|t| t != &turn_id) {
                    let mut flushed = self.drain_staged();
                    self.staged_turn = Some(turn_id);
                    self.staged_message.push_str(&text);
                    flushed.extend(self.drain_staged());
                    return BatchAction::FlushImmediate(flushed);
                }
                self.staged_turn = Some(turn_id);
                self.staged_message.push_str(&text);
                BatchAction::Buffered
            }
            discrete => {
                let mut out = self.drain_staged();
                out.push(discrete);
                self.last_flush = Instant::now();
                self.flushes_emitted += 1;
                BatchAction::FlushImmediate(out)
            }
        }
    }

    /// Flushes all staged reasoning/message text unconditionally (called by the
    /// 16 ms coalescing timer or on stream shutdown).
    pub fn flush(&mut self) -> Vec<AgentEvent> {
        let out = self.drain_staged();
        if !out.is_empty() {
            self.last_flush = Instant::now();
            self.flushes_emitted += 1;
        }
        out
    }

    fn drain_staged(&mut self) -> Vec<AgentEvent> {
        let mut out = Vec::new();
        let Some(turn_id) = self.staged_turn.take() else {
            return out;
        };
        if !self.staged_reasoning.is_empty() {
            out.push(AgentEvent::ReasoningDelta {
                turn_id: turn_id.clone(),
                text: std::mem::take(&mut self.staged_reasoning),
            });
        }
        if !self.staged_message.is_empty() {
            out.push(AgentEvent::MessageDelta {
                turn_id,
                text: std::mem::take(&mut self.staged_message),
            });
        }
        out
    }
}

/// One parsed, cacheable block of a streaming Markdown assistant reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownSegment {
    Prose(String),
    CodeFence {
        language: String,
        code: String,
        closed: bool,
    },
}

/// Incremental Markdown block buffer that keeps completed blocks immutable
/// (`Arc<MarkdownSegment>`) and only mutates the trailing dirty segment on
/// incoming token deltas.
#[derive(Debug, Clone, Default)]
pub struct IncrementalMarkdown {
    raw: String,
    /// Byte offset up to which `completed` segments have been finalized.
    finalized_offset: usize,
    completed: Vec<Arc<MarkdownSegment>>,
    trailing: Option<MarkdownSegment>,
    in_fence_lang: Option<String>,
}

impl IncrementalMarkdown {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn completed_segments(&self) -> &[Arc<MarkdownSegment>] {
        &self.completed
    }

    pub fn trailing_segment(&self) -> Option<&MarkdownSegment> {
        self.trailing.as_ref()
    }

    /// Appends a streamed delta and incrementally updates ONLY the trailing dirty
    /// portion of the document, promoting closed paragraphs/fences into immutable
    /// cached `Arc<MarkdownSegment>` entries.
    pub fn push_delta(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.raw.push_str(delta);
        self.reparse_tail();
    }

    /// Finalizes any remaining open trailing segment once `TurnCompleted` arrives.
    pub fn finish(&mut self) {
        if let Some(seg) = self.trailing.take() {
            self.completed.push(Arc::new(seg));
            self.finalized_offset = self.raw.len();
            self.in_fence_lang = None;
        }
    }

    /// Returns all segments (immutable completed + optional trailing dirty block).
    pub fn segments(&self) -> Vec<MarkdownSegment> {
        let mut out: Vec<MarkdownSegment> = self
            .completed
            .iter()
            .map(|seg| (**seg).clone())
            .collect();
        if let Some(tail) = &self.trailing {
            out.push(tail.clone());
        }
        out
    }

    fn reparse_tail(&mut self) {
        // Scan only from `finalized_offset` forward!
        let tail = &self.raw[self.finalized_offset..];
        let mut pos = 0usize;
        let bytes = tail.as_bytes();

        // Advance `finalized_offset` across every complete newline-terminated block boundary.
        while pos < tail.len() {
            if let Some(lang) = self.in_fence_lang.clone() {
                // Inside an open code fence: look for a closing ``` line.
                let rest = &tail[pos..];
                if let Some(close_idx) = find_closing_fence_line(rest) {
                    let code_end = pos + close_idx.code_end;
                    let code = tail[pos..code_end].to_owned();
                    self.completed.push(Arc::new(MarkdownSegment::CodeFence {
                        language: lang,
                        code,
                        closed: true,
                    }));
                    pos += close_idx.next_offset;
                    self.finalized_offset += pos;
                    self.in_fence_lang = None;
                    self.trailing = None;
                    // Re-slice from new finalized_offset on next loop.
                    return self.reparse_tail();
                } else {
                    self.trailing = Some(MarkdownSegment::CodeFence {
                        language: lang,
                        code: rest.to_owned(),
                        closed: false,
                    });
                    return;
                }
            } else {
                // In prose mode: check if a fenced code block begins on a line boundary.
                let rest = &tail[pos..];
                if let Some(open) = find_opening_fence_line(rest) {
                    let before = rest[..open.line_start].trim_end_matches('\n');
                    if !before.trim().is_empty() {
                        self.completed
                            .push(Arc::new(MarkdownSegment::Prose(before.to_owned())));
                    }
                    self.finalized_offset += pos + open.after_header;
                    self.in_fence_lang = Some(open.language);
                    self.trailing = None;
                    return self.reparse_tail();
                }
                // Check for a double-newline paragraph break so long prose freezes completed paragraphs.
                if let Some(split_at) = rest.find("\n\n") {
                    let para = rest[..split_at].trim_end();
                    if !para.is_empty() {
                        self.completed
                            .push(Arc::new(MarkdownSegment::Prose(para.to_owned())));
                    }
                    self.finalized_offset += pos + split_at + 2;
                    self.trailing = None;
                    return self.reparse_tail();
                }
                if !rest.is_empty() {
                    self.trailing = Some(MarkdownSegment::Prose(rest.to_owned()));
                } else {
                    self.trailing = None;
                }
                let _ = bytes;
                return;
            }
        }
        self.trailing = None;
    }
}

struct FenceOpen {
    line_start: usize,
    after_header: usize,
    language: String,
}

struct FenceClose {
    code_end: usize,
    next_offset: usize,
}

fn find_opening_fence_line(text: &str) -> Option<FenceOpen> {
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            // Only commit opening fence once its header line has a newline.
            if line.ends_with('\n') {
                let language = rest.trim().to_owned();
                return Some(FenceOpen {
                    line_start: offset,
                    after_header: offset + line.len(),
                    language,
                });
            }
        }
        offset += line.len();
    }
    None
}

fn find_closing_fence_line(text: &str) -> Option<FenceClose> {
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == "```" && line.ends_with('\n') {
            let code_end = offset.saturating_sub(usize::from(
                offset > 0 && text.as_bytes()[offset - 1] == b'\n',
            ));
            return Some(FenceClose {
                code_end,
                next_offset: offset + line.len(),
            });
        }
        offset += line.len();
    }
    None
}

/// Semantic classification of one line inside a [`agent_core::UnifiedDiff`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    FileHeader,
    HunkHeader,
    Added,
    Removed,
    Context,
}

/// Pre-parsed line inside a unified diff for fast zero-allocation GPUI rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledDiffLine {
    pub kind: DiffLineKind,
    pub text: String,
}

/// Parses a unified diff patch string into classified lines (capped if needed).
pub fn parse_unified_diff_lines(patch: &str, max_lines: usize) -> Vec<StyledDiffLine> {
    patch
        .lines()
        .take(max_lines)
        .map(|line| {
            let kind = if line.starts_with("+++") || line.starts_with("---") {
                DiffLineKind::FileHeader
            } else if line.starts_with("@@") {
                DiffLineKind::HunkHeader
            } else if line.starts_with('+') {
                DiffLineKind::Added
            } else if line.starts_with('-') {
                DiffLineKind::Removed
            } else {
                DiffLineKind::Context
            };
            StyledDiffLine {
                kind,
                text: line.to_owned(),
            }
        })
        .collect()
}
