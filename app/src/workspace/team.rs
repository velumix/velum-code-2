//! Team Room (`ViewKind::Team`): Mission Control + clean bot group chat.
//!
//! Structured as a focused three-pane workspace:
//! - **Left Roster Rail**: compact bot presence, quick `@` targeting, per-bot
//!   stream filter, and 1:1 chat jump.
//! - **Center Chat Stream**: defaults to quiet Conversation + Decisions (`Chat`)
//!   with one-click switching to `All`, `Decisions`, `Activity`, and `Errors`,
//!   inline tool-approval cards for `team-reply-*` & active workspace runs, live
//!   replying rows with a Stop action, and a live-preview mention composer.
//! - **Right Overview Panel** (toggleable): at-a-glance Needs Attention, Live
//!   Activity (workspace-scoped), Recent Decisions, and Workspace Board/Schedule
//!   pulse with quick links.
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use chrono::{Local, NaiveDate, TimeZone as _};
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    text::TextView,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use super::bots::bot_initials;
use crate::backend::{self, BotProfile, TeamMessage, TeamRequest};
use crate::panels::{bot_color, folder_name};
use crate::ui::UiStyled as _;
use crate::workspace::relative_time;
use crate::{markdown_style, palette as c, ViewKind, Workspace, MONO};

/// Consecutive chat messages from one author within this window render as
/// one group (avatar and name once).
const GROUP_WINDOW: u64 = 300;
/// Activity lines (runs, board moves) are summaries; long run notes are cut.
const ACTIVITY_CHARS: usize = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeamFilter {
    Chat,
    All,
    Decisions,
    Activity,
    Errors,
}

impl TeamFilter {
    const ALL: [Self; 5] = [
        Self::Chat,
        Self::All,
        Self::Decisions,
        Self::Activity,
        Self::Errors,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat",
            Self::All => "All",
            Self::Decisions => "Decisions",
            Self::Activity => "Activity",
            Self::Errors => "Errors",
        }
    }

    fn matches(self, kind: &str) -> bool {
        match self {
            Self::Chat => matches!(kind, "chat" | "decision" | "system"),
            Self::All => true,
            Self::Decisions => kind == "decision",
            Self::Activity => matches!(kind, "run" | "board" | "handoff" | "delegate"),
            Self::Errors => kind == "error",
        }
    }
}

/// Icon, accent color and verb for one activity line.
fn activity_style(kind: &str) -> (IconName, Hsla, &'static str) {
    match kind {
        "run" => (IconName::Cpu, c::accent(), "run"),
        "board" => (IconName::LayoutDashboard, c::green(), "board"),
        "handoff" => (IconName::Replace, c::purple(), "handoff"),
        "delegate" => (IconName::Plus, c::purple(), "delegated"),
        "error" => (IconName::TriangleAlert, c::red(), "error"),
        _ => (IconName::Bell, c::yellow(), "note"),
    }
}

fn msg_key(id: &str) -> usize {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish() as usize
}

fn canonical_ws_key(raw: &str) -> String {
    let path = std::path::PathBuf::from(raw);
    let resolved = path
        .canonicalize()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| raw.trim().to_owned());
    if cfg!(windows) {
        resolved.to_lowercase()
    } else {
        resolved
    }
}

fn local_date(ts: u64) -> Option<NaiveDate> {
    Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt| dt.date_naive())
}

fn day_label(day: NaiveDate) -> String {
    let today = Local::now().date_naive();
    if day == today {
        "Today".into()
    } else if Some(day) == today.pred_opt() {
        "Yesterday".into()
    } else {
        day.format("%A, %B %-d").to_string()
    }
}

fn clock(ts: u64) -> String {
    Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt| dt.format("%-I:%M %p").to_string())
        .unwrap_or_default()
}

fn clip(text: &str, chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= chars {
        flat
    } else {
        format!("{}…", flat.chars().take(chars).collect::<String>())
    }
}

fn is_mention_boundary_before(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(c) => !c.is_alphanumeric() && c != '_' && c != '-',
    }
}

fn is_mention_boundary_after(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(c) => !c.is_alphanumeric() && c != '_',
    }
}

/// Finds the byte span `(start, end)` of the first `@name` mention in `text`
/// at clean word boundaries (case-insensitive, safe on arbitrary Unicode).
fn find_mention_span(text: &str, name: &str) -> Option<(usize, usize)> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let needle_chars: Vec<String> = trimmed
        .chars()
        .map(|ch| ch.to_lowercase().to_string())
        .collect();
    let mut prev_char: Option<char> = None;
    for (at_byte, ch) in text.char_indices() {
        if ch == '@' && is_mention_boundary_before(prev_char) {
            let after_at = &text[at_byte + 1..];
            let mut iter = after_at.char_indices();
            let mut matched = true;
            let mut end_rel = 0usize;
            for expected in &needle_chars {
                match iter.next() {
                    Some((pos, cand)) if cand.to_lowercase().to_string() == *expected => {
                        end_rel = pos + cand.len_utf8();
                    }
                    _ => {
                        matched = false;
                        break;
                    }
                }
            }
            if matched {
                let end_byte = at_byte + 1 + end_rel;
                let next_char = text[end_byte..].chars().next();
                if is_mention_boundary_after(next_char) {
                    return Some((at_byte, end_byte));
                }
            }
        }
        prev_char = Some(ch);
    }
    None
}

/// Returns whether `@name` appears in `text` at clean word boundaries
/// (case-insensitive), avoiding false matches like `alice@bot.com` or
/// `@Code Reviewer` inside `@Code Reviewer 2`.
fn text_mentions_name(text: &str, name: &str) -> bool {
    find_mention_span(text, name).is_some()
}

/// Removes an `@Name` mention token from a draft string cleanly.
fn remove_mention_from_draft(text: &str, name: &str) -> String {
    let Some((start, end)) = find_mention_span(text, name) else {
        return text.to_owned();
    };
    let mut cut_end = end;
    if text[cut_end..].starts_with(' ') {
        cut_end += 1;
    }
    let mut result = String::with_capacity(text.len());
    result.push_str(&text[..start]);
    result.push_str(&text[cut_end..]);
    result.trim_start().to_owned()
}

/// Bolds `@Name` mentions of known bots (longest names first, skipping code
/// spans and already-bolded mentions) so they stand out cleanly in Markdown.
fn emphasize_mentions(text: &str, bots: &[BotProfile]) -> String {
    let mut names: Vec<&str> = bots
        .iter()
        .map(|b| b.name.trim())
        .filter(|n| !n.is_empty())
        .collect();
    names.sort_by_key(|name| (std::cmp::Reverse(name.len()), *name));
    names.dedup();
    if names.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0usize;
    let bytes = text.as_bytes();
    let mut in_inline_code = false;
    let mut in_fenced_code = false;
    while i < bytes.len() {
        if text[i..].starts_with("```") {
            in_fenced_code = !in_fenced_code;
            out.push_str("```");
            i += 3;
            continue;
        }
        if !in_fenced_code && bytes[i] == b'`' {
            in_inline_code = !in_inline_code;
            out.push('`');
            i += 1;
            continue;
        }
        if !in_fenced_code && !in_inline_code && bytes[i] == b'@' {
            let before = text[..i].chars().next_back();
            let already_bold = text[..i].ends_with("**");
            if is_mention_boundary_before(before) && !already_bold {
                let rest = &text[i + 1..];
                let mut matched = None;
                for name in &names {
                    if rest.len() >= name.len()
                        && rest.is_char_boundary(name.len())
                        && rest[..name.len()].eq_ignore_ascii_case(name)
                    {
                        let after = rest[name.len()..].chars().next();
                        if is_mention_boundary_after(after) {
                            matched = Some(&rest[..name.len()]);
                            break;
                        }
                    }
                }
                if let Some(m) = matched {
                    out.push_str("**@");
                    out.push_str(m);
                    out.push_str("**");
                    i += 1 + m.len();
                    continue;
                }
            }
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn avatar(label: String, color: Hsla, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .text_meta()
        .font_semibold()
        .text_color(c::bg())
        .child(label)
}

impl Workspace {
    /// Entering the room: load messages plus bots, automations, and board pulse.
    pub(crate) fn open_team(&mut self, cx: &mut Context<Self>) {
        self.team_confirm_clear = false;
        if self.bots_view.is_none() {
            self.load_bots(cx);
        }
        if self.automation_view.is_none() {
            self.load_automations(cx);
        }
        if self.board.is_none() {
            self.load_board(cx);
        }
        self.team_last_id = None;
        self.load_team(cx);
    }

    pub(crate) fn load_team(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let expected_ws = workspace.clone();
        self.team_req_gen = self.team_req_gen.wrapping_add(1);
        let req_gen = self.team_req_gen;
        self.team_loading = true;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::team_view(&app, TeamRequest::List { workspace }));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.team_req_gen != req_gen || this.workspace_path() != expected_ws {
                    return;
                }
                this.team_loading = false;
                match res {
                    Ok(view) => this.apply_team_view(view),
                    Err(err) => {
                        this.team_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Stores a fresh room snapshot; new messages pin the feed to the bottom
    /// and mark seen while the room is open.
    fn apply_team_view(&mut self, view: backend::TeamView) {
        let newest = view.messages.last().map(|m| m.id.clone());
        if newest != self.team_last_id {
            self.team_last_id = newest.clone();
            self.team_scroll.scroll_to_bottom();
        }
        // On first snapshot while away from Team Room, initialize `team_seen_id`
        // to the existing history tip so old messages don't light up as unread,
        // while subsequent messages arriving into an initially empty room DO trigger unread.
        if self.view == ViewKind::Team || !self.team_seen_initialized {
            self.team_seen_id = newest;
            self.team_seen_initialized = true;
        }
        self.team_view_data = Some(view);
    }

    /// Unread room messages (anyone but you) + pending Team Room approvals for
    /// the sidebar badge.
    pub(crate) fn team_badge(&self) -> Option<String> {
        let approval_count = self.team_pending_approval_count();
        if self.view == ViewKind::Team {
            return (approval_count > 0).then(|| approval_count.to_string());
        }
        let unread = if !self.team_seen_initialized {
            0
        } else {
            self.team_view_data
                .as_ref()
                .map(|v| {
                    let start = self
                        .team_seen_id
                        .as_deref()
                        .and_then(|seen| v.messages.iter().position(|m| m.id == seen))
                        .map(|ix| ix + 1)
                        .unwrap_or(0);
                    v.messages[start..]
                        .iter()
                        .filter(|m| m.author_id != "user")
                        .count()
                })
                .unwrap_or(0)
        };
        let total = unread + approval_count;
        (total > 0).then(|| total.to_string())
    }

    fn bot_replying(&self, bot_id: &str) -> bool {
        self.team_view_data
            .as_ref()
            .is_some_and(|v| v.replying.iter().any(|id| id == bot_id))
    }

    /// Live presence for one bot in this workspace: (working, current activity).
    fn bot_presence(&self, bot_id: &str) -> (bool, Option<String>) {
        if self.bot_replying(bot_id) {
            return (true, Some("Replying in room".into()));
        }
        if let Some(thread) = self
            .threads
            .iter()
            .find(|t| t.running && t.bot_id.as_deref() == Some(bot_id))
        {
            return (true, Some(thread.title.to_string()));
        }
        let ws_key = canonical_ws_key(&self.workspace_path());
        if let Some(run) = self.automation_view.as_ref().and_then(|v| {
            v.snapshot.runs.iter().find(|r| {
                r.status == "running"
                    && r.bot_id == bot_id
                    && canonical_ws_key(&r.workspace) == ws_key
            })
        }) {
            return (true, Some(run.task.clone()));
        }
        (false, None)
    }

    /// Collects pending tool approvals for active `team-reply-*` sessions and
    /// active automation runs in this workspace so Team Room never deadlocks.
    fn team_pending_approvals(
        &self,
        bots: &[BotProfile],
    ) -> Vec<(String, String, backend::Request)> {
        let mut out = Vec::new();
        let ws_key = canonical_ws_key(&self.workspace_path());
        let reply_map: Vec<(String, String)> = self
            .team_view_data
            .as_ref()
            .map(|v| v.replying_sessions.clone())
            .unwrap_or_default();
        let ws_runs: Vec<(String, String)> = self
            .automation_view
            .as_ref()
            .map(|v| {
                v.snapshot
                    .runs
                    .iter()
                    .filter(|r| r.status == "running" && canonical_ws_key(&r.workspace) == ws_key)
                    .map(|r| (r.session_id.clone(), format!("{} · {}", r.bot_name, r.task)))
                    .collect()
            })
            .unwrap_or_default();

        for (session_id, snap) in &self.automation_approvals {
            let label = if let Some((_, bot_id)) =
                reply_map.iter().find(|(sid, _)| sid == session_id)
            {
                let name = bots
                    .iter()
                    .find(|b| b.id == *bot_id)
                    .map(|b| b.name.clone())
                    .unwrap_or_else(|| "Bot".into());
                format!("{name} · room reply")
            } else if session_id.starts_with("team-reply-") {
                "Team Room reply".into()
            } else if let Some((_, run_label)) = ws_runs.iter().find(|(sid, _)| sid == session_id) {
                run_label.clone()
            } else {
                continue;
            };
            for req in &snap.requests {
                if matches!(req.status.as_str(), "pending" | "submitting") {
                    out.push((session_id.clone(), label.clone(), req.clone()));
                }
            }
        }
        out
    }

    fn team_pending_approval_count(&self) -> usize {
        let bots = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default();
        self.team_pending_approvals(&bots).len()
    }

    fn stop_team_reply(&mut self, session_id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::stop(&app, &session_id));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = res {
                    this.team_notice = Some((err, true));
                } else {
                    this.load_team(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_team_mutation(
        &mut self,
        request: TeamRequest,
        restore_draft_on_err: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let expected_ws = self.workspace_path();
        self.team_req_gen = self.team_req_gen.wrapping_add(1);
        let req_gen = self.team_req_gen;
        let win_handle = self.window_handle;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::team_view(&app, request));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.workspace_path() != expected_ws {
                    return;
                }
                match res {
                    Ok(view) => {
                        if this.team_req_gen <= req_gen {
                            this.apply_team_view(view);
                        }
                    }
                    Err(err) => {
                        this.team_notice = Some((err, true));
                        if let Some(draft) = restore_draft_on_err {
                            let current = this.team_input.read(cx).value().to_owned();
                            if current.trim().is_empty() {
                                let input = this.team_input.clone();
                                let _ = win_handle.update(cx, |_, window, cx| {
                                    input.update(cx, |s, cx| s.set_value(draft, window, cx));
                                });
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn clear_team_room(&mut self, cx: &mut Context<Self>) {
        if !self.team_confirm_clear {
            self.team_confirm_clear = true;
            self.team_notice = Some((
                "Clear this room's message history? Click Confirm clear. Board tasks and runs are untouched.".into(),
                false,
            ));
            cx.notify();
            return;
        }
        self.team_confirm_clear = false;
        self.team_notice = Some(("Team Room cleared.".into(), false));
        let workspace = self.workspace_path();
        self.run_team_mutation(TeamRequest::Clear { workspace }, None, cx);
    }

    /// Bots @mentioned in `text` (word-boundary matched, longest names first so
    /// `@Code Reviewer 2` never also wakes `@Code Reviewer`).
    fn mentioned_bots<'a>(&self, bots: &'a [BotProfile], text: &str) -> Vec<&'a BotProfile> {
        let mut enabled: Vec<&'a BotProfile> = bots.iter().filter(|b| b.enabled).collect();
        enabled.sort_by_key(|b| std::cmp::Reverse(b.name.len()));
        let mut matched_ids: Vec<&str> = Vec::new();
        let mut remaining = text.to_owned();
        for bot in enabled {
            if text_mentions_name(&remaining, &bot.name) {
                matched_ids.push(&bot.id);
                remaining = remove_mention_from_draft(&remaining, &bot.name);
            }
        }
        // Return in roster order so user sees predictable wake order.
        bots.iter()
            .filter(|b| matched_ids.contains(&b.id.as_str()))
            .collect()
    }

    /// Composer submit: post to the room. The backend wakes every
    /// @mentioned bot (at most three) for a live reply right here.
    pub(crate) fn send_team_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.team_input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let restore = text.clone();
        self.team_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.team_confirm_clear = false;
        let bots = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default();
        let mentioned: Vec<BotProfile> = self
            .mentioned_bots(&bots, &text)
            .into_iter()
            .take(3)
            .cloned()
            .collect();
        self.team_notice = None;
        let workspace = self.workspace_path();
        self.run_team_mutation(
            TeamRequest::Post {
                workspace,
                author_id: "user".into(),
                author_name: "You".into(),
                text,
                mentions: mentioned.iter().map(|b| b.id.clone()).collect(),
            },
            Some(restore),
            cx,
        );
        cx.notify();
    }

    fn toggle_mention(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.team_input.read(cx).value().to_owned();
        let next = if text_mentions_name(&current, &name) {
            remove_mention_from_draft(&current, &name)
        } else {
            let sep = if current.is_empty() || current.ends_with(' ') {
                ""
            } else {
                " "
            };
            format!("{current}{sep}@{name} ")
        };
        self.team_input
            .update(cx, |s, cx| s.set_value(next, window, cx));
        self.team_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn prefill_team_prompt(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        self.team_input
            .update(cx, |s, cx| s.set_value(prompt, window, cx));
        self.team_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Opens (or creates) the 1:1 chat thread for an enabled bot.
    fn open_bot_chat(&mut self, bot: BotProfile, cx: &mut Context<Self>) {
        if !bot.enabled {
            self.team_notice = Some((
                format!("{} is paused. Enable it in Bots Studio to chat.", bot.name),
                true,
            ));
            cx.notify();
            return;
        }
        if let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.bot_id.as_deref() == Some(bot.id.as_str()))
        {
            self.select(ix, cx);
        } else {
            self.pending_bot = Some(bot);
            self.new_thread(cx);
        }
        self.show_view(ViewKind::Chat, cx);
    }

    /// Left rail: compact bot roster with live presence, mention toggle, stream
    /// focus filter, and 1:1 chat jump.
    fn team_roster_rail(
        &self,
        bots: &[BotProfile],
        draft_mentions: &[&BotProfile],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rail = v_flex()
            .id("team-presence-scroll")
            .w(px(224.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(c::border())
            .bg(c::surface())
            .p_2()
            .gap_1p5()
            .child(
                h_flex()
                    .px_1()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_meta()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child(format!("ROSTER · {}", bots.len())),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("team-rail-new-bot")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .label("New")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show_view(ViewKind::Bots, cx)),
                            ),
                    ),
            );
        if bots.is_empty() {
            rail = rail.child(
                v_flex()
                    .p_2p5()
                    .gap_2()
                    .radius_control()
                    .border_1()
                    .border_color(c::border())
                    .bg(c::bg())
                    .child(div().text_meta().text_color(c::text_muted()).child(
                        "No specialists yet. Create bots in Bots Studio to collaborate here.",
                    ))
                    .child(
                        Button::new("team-create-bot")
                            .primary()
                            .xsmall()
                            .label("Open Bots Studio")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show_view(ViewKind::Bots, cx)),
                            ),
                    ),
            );
        }
        for (ix, bot) in bots.iter().enumerate() {
            let (is_working, activity) = self.bot_presence(&bot.id);
            let is_replying = self.bot_replying(&bot.id);
            let is_targeted = draft_mentions.iter().any(|m| m.id == bot.id);
            let is_filtered = self.team_bot_filter.as_deref() == Some(bot.id.as_str());
            let accent = bot_color(&bot.color);
            let mention_name = bot.name.clone();
            let filter_bot_id = bot.id.clone();
            let chat_bot = bot.clone();
            let (badge_label, badge_color) = if !bot.enabled {
                ("Paused", c::text_subtle())
            } else if is_replying {
                ("Replying", c::green())
            } else if is_working {
                ("Working", c::accent())
            } else {
                ("Ready", c::text_muted())
            };
            let mut card = v_flex()
                .id(("team-bot", ix))
                .p_2()
                .gap_1p5()
                .radius_control()
                .border_1()
                .border_color(if is_filtered {
                    c::accent()
                } else if is_working {
                    accent.opacity(0.65)
                } else if is_targeted {
                    accent.opacity(0.45)
                } else {
                    c::border()
                })
                .bg(if is_filtered { c::element() } else { c::bg() })
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .relative()
                                .child(avatar(bot_initials(&bot.name), accent, 28.))
                                .child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .right_0()
                                        .size(px(8.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(c::bg())
                                        .bg(if is_working {
                                            c::green()
                                        } else if bot.enabled {
                                            c::text_subtle()
                                        } else {
                                            c::red()
                                        }),
                                ),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_meta()
                                                .font_semibold()
                                                .text_color(if bot.enabled {
                                                    c::text()
                                                } else {
                                                    c::text_muted()
                                                })
                                                .truncate()
                                                .child(bot.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_meta()
                                                .text_color(badge_color)
                                                .child(badge_label),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .truncate()
                                        .child(if let Some(task) = &activity {
                                            clip(task, 36)
                                        } else if !bot.role.trim().is_empty() {
                                            bot.role.clone()
                                        } else {
                                            bot.provider.label().to_owned()
                                        }),
                                ),
                        ),
                );
            let mention_btn = Button::new(("team-mention", ix))
                .xsmall()
                .label(if is_targeted { "@ Added" } else { "@" })
                .disabled(!bot.enabled);
            let mention_btn = if is_targeted {
                mention_btn.primary()
            } else {
                mention_btn.ghost()
            };
            let filter_btn = Button::new(("team-focus-bot", ix))
                .xsmall()
                .label(if is_filtered { "Focused" } else { "Focus" });
            let filter_btn = if is_filtered {
                filter_btn.primary()
            } else {
                filter_btn.ghost()
            };
            card = card.child(
                h_flex()
                    .gap_1()
                    .child(
                        mention_btn.on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_mention(mention_name.clone(), window, cx);
                        })),
                    )
                    .child(filter_btn.on_click(cx.listener(move |this, _, _, cx| {
                        if this.team_bot_filter.as_deref() == Some(filter_bot_id.as_str()) {
                            this.team_bot_filter = None;
                        } else {
                            this.team_bot_filter = Some(filter_bot_id.clone());
                        }
                        cx.notify();
                    })))
                    .child(div().flex_1())
                    .child(
                        Button::new(("team-chat", ix))
                            .ghost()
                            .xsmall()
                            .label("1:1")
                            .disabled(!bot.enabled)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_bot_chat(chat_bot.clone(), cx);
                            })),
                    ),
            );
            rail = rail.child(card);
        }
        rail.into_any_element()
    }

    /// Right Overview Drawer: live mission control for this workspace
    /// (Needs Attention, Live Activity, Recent Decisions, Workspace Pulse).
    fn team_overview_drawer(
        &self,
        bots: &[BotProfile],
        messages: &[TeamMessage],
        approvals: &[(String, String, backend::Request)],
        replying_sessions: &[(String, String)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ws_key = canonical_ws_key(&self.workspace_path());
        let recent_decisions: Vec<&TeamMessage> = messages
            .iter()
            .rev()
            .filter(|m| m.kind == "decision")
            .take(4)
            .collect();
        let error_count = messages.iter().filter(|m| m.kind == "error").count();
        let active_threads: Vec<(usize, String, String)> = self
            .threads
            .iter()
            .enumerate()
            .filter(|(_, t)| t.running && t.bot_id.is_some())
            .map(|(ix, t)| {
                let bot_name = t
                    .bot_id
                    .as_deref()
                    .and_then(|id| bots.iter().find(|b| b.id == id))
                    .map(|b| b.name.clone())
                    .unwrap_or_else(|| "Bot".into());
                (ix, bot_name, t.title.to_string())
            })
            .collect();
        let ws_jobs: Vec<_> = self
            .automation_view
            .as_ref()
            .map(|v| {
                v.snapshot
                    .jobs
                    .iter()
                    .filter(|j| canonical_ws_key(&j.workspace) == ws_key)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let active_scheduled = ws_jobs
            .iter()
            .filter(|j| !j.paused && matches!(j.status.as_str(), "scheduled" | "running"))
            .count();
        let ws_running_runs: Vec<_> = self
            .automation_view
            .as_ref()
            .map(|v| {
                v.snapshot
                    .runs
                    .iter()
                    .filter(|r| r.status == "running" && canonical_ws_key(&r.workspace) == ws_key)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let mut drawer = v_flex()
            .id("team-overview-scroll")
            .w(px(276.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(c::border())
            .bg(c::surface())
            .p_3()
            .gap_3();

        // 1. Needs Attention (approvals / errors).
        if !approvals.is_empty() || error_count > 0 {
            let mut box_el = v_flex()
                .p_2p5()
                .gap_1p5()
                .radius_control()
                .bg(c::bg())
                .border_1()
                .border_color(if !approvals.is_empty() {
                    c::yellow()
                } else {
                    c::red().opacity(0.6)
                })
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(Icon::new(IconName::TriangleAlert).xsmall().text_color(
                            if !approvals.is_empty() {
                                c::yellow()
                            } else {
                                c::red()
                            },
                        ))
                        .child(
                            div()
                                .text_meta()
                                .font_semibold()
                                .text_color(c::text())
                                .child("NEEDS ATTENTION"),
                        ),
                );
            if !approvals.is_empty() {
                box_el = box_el.child(div().text_meta().text_color(c::yellow()).child(format!(
                    "{} tool approval(s) waiting in the room banner.",
                    approvals.len()
                )));
            }
            if error_count > 0 {
                box_el = box_el.child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .text_meta()
                                .text_color(c::red())
                                .child(format!("{error_count} error event(s) in room")),
                        )
                        .child(
                            Button::new("team-ov-errors")
                                .ghost()
                                .xsmall()
                                .label("View")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.team_filter = TeamFilter::Errors;
                                    this.team_scroll.scroll_to_bottom();
                                    cx.notify();
                                })),
                        ),
                );
            }
            drawer = drawer.child(box_el);
        }

        // 2. Live Now (workspace-scoped).
        let mut live_sec = v_flex().gap_1p5().child(
            div()
                .text_meta()
                .font_semibold()
                .text_color(c::text_muted())
                .child("LIVE NOW"),
        );
        if replying_sessions.is_empty() && active_threads.is_empty() && ws_running_runs.is_empty() {
            live_sec = live_sec.child(
                div()
                    .p_2()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .text_meta()
                    .text_color(c::text_muted())
                    .child("All quiet. @mention a bot below to start a live discussion."),
            );
        } else {
            for (ix, (sid, bot_id)) in replying_sessions.iter().enumerate() {
                let name = bots
                    .iter()
                    .find(|b| b.id == *bot_id)
                    .map(|b| b.name.clone())
                    .unwrap_or_else(|| "Bot".into());
                let stop_sid = sid.clone();
                live_sec = live_sec.child(
                    h_flex()
                        .px_2()
                        .py_1p5()
                        .gap_1p5()
                        .radius_control()
                        .bg(c::bg())
                        .border_1()
                        .border_color(c::green().opacity(0.45))
                        .items_center()
                        .child(div().size(px(6.)).rounded_full().bg(c::green()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_meta()
                                .text_color(c::text())
                                .truncate()
                                .child(format!("{name} · replying")),
                        )
                        .child(
                            Button::new(("team-ov-stop", ix))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Square)
                                .label("Stop")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.stop_team_reply(stop_sid.clone(), cx);
                                })),
                        ),
                );
            }
            for (ix, (tix, name, title)) in active_threads.into_iter().enumerate() {
                live_sec = live_sec.child(
                    h_flex()
                        .px_2()
                        .py_1p5()
                        .gap_1p5()
                        .radius_control()
                        .bg(c::bg())
                        .border_1()
                        .border_color(c::border())
                        .items_center()
                        .child(div().size(px(6.)).rounded_full().bg(c::accent()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_meta()
                                .text_color(c::text())
                                .truncate()
                                .child(format!("{name} · {}", clip(&title, 28))),
                        )
                        .child(
                            Button::new(("team-ov-thread", ix))
                                .ghost()
                                .xsmall()
                                .label("Open")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select(tix, cx);
                                    this.show_view(ViewKind::Chat, cx);
                                })),
                        ),
                );
            }
            for (ix, run) in ws_running_runs.into_iter().enumerate() {
                live_sec = live_sec.child(
                    h_flex()
                        .px_2()
                        .py_1p5()
                        .gap_1p5()
                        .radius_control()
                        .bg(c::bg())
                        .border_1()
                        .border_color(c::border())
                        .items_center()
                        .child(Icon::new(IconName::Cpu).xsmall().text_color(c::accent()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_meta()
                                .text_color(c::text())
                                .truncate()
                                .child(format!("{} · {}", run.bot_name, clip(&run.task, 26))),
                        )
                        .child(
                            Button::new(("team-ov-run", ix))
                                .ghost()
                                .xsmall()
                                .label("View")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_view(ViewKind::Automations, cx);
                                })),
                        ),
                );
            }
        }
        drawer = drawer.child(live_sec);

        // 3. Recent Decisions.
        let mut dec_sec = v_flex().gap_1p5().child(
            h_flex()
                .items_center()
                .child(
                    div()
                        .text_meta()
                        .font_semibold()
                        .text_color(c::text_muted())
                        .child("RECENT DECISIONS"),
                )
                .child(div().flex_1())
                .when(!recent_decisions.is_empty(), |row| {
                    row.child(
                        Button::new("team-ov-all-decisions")
                            .ghost()
                            .xsmall()
                            .label("All")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.team_filter = TeamFilter::Decisions;
                                this.team_scroll.scroll_to_bottom();
                                cx.notify();
                            })),
                    )
                }),
        );
        if recent_decisions.is_empty() {
            dec_sec = dec_sec.child(
                div()
                    .p_2()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .text_meta()
                    .text_color(c::text_muted())
                    .child("No team decisions recorded yet."),
            );
        } else {
            for (ix, dec) in recent_decisions.into_iter().enumerate() {
                let accent = self.author_accent(bots, dec);
                dec_sec = dec_sec.child(
                    v_flex()
                        .id(("team-ov-dec", ix))
                        .p_2()
                        .gap_0p5()
                        .radius_control()
                        .bg(c::bg())
                        .border_1()
                        .border_color(accent.opacity(0.35))
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(Icon::new(IconName::CircleCheck).xsmall().text_color(accent))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_meta()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .truncate()
                                        .child(dec.author_name.clone()),
                                )
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(relative_time(dec.ts)),
                                ),
                        )
                        .child(
                            div()
                                .text_meta()
                                .text_color(c::text_muted())
                                .child(clip(&dec.text, 110)),
                        ),
                );
            }
        }
        drawer = drawer.child(dec_sec);

        // 4. Workspace Board & Schedule Pulse.
        let mut pulse = v_flex()
            .p_2p5()
            .gap_2()
            .radius_control()
            .bg(c::bg())
            .border_1()
            .border_color(c::border())
            .child(
                div()
                    .text_meta()
                    .font_semibold()
                    .text_color(c::text_muted())
                    .child("WORKSPACE PULSE"),
            );
        if let Some(board) = &self.board {
            let todo = board.cards.iter().filter(|c| c.column == "backlog").count();
            let prog = board
                .cards
                .iter()
                .filter(|c| c.column == "progress")
                .count();
            let rev = board.cards.iter().filter(|c| c.column == "review").count();
            let done = board.cards.iter().filter(|c| c.column == "done").count();
            pulse = pulse.child(
                h_flex()
                    .gap_1p5()
                    .flex_wrap()
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(c::surface())
                            .text_meta()
                            .text_color(c::text_muted())
                            .child(format!("{todo} backlog")),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(c::surface())
                            .text_meta()
                            .text_color(c::accent())
                            .child(format!("{prog} active")),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(c::surface())
                            .text_meta()
                            .text_color(c::yellow())
                            .child(format!("{rev} review")),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(c::surface())
                            .text_meta()
                            .text_color(c::green())
                            .child(format!("{done} done")),
                    ),
            );
        }
        pulse = pulse
            .child(div().text_meta().text_color(c::text_muted()).child(format!(
                "{active_scheduled} scheduled job(s) in this workspace"
            )))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Button::new("team-ov-board")
                            .ghost()
                            .xsmall()
                            .icon(IconName::LayoutDashboard)
                            .label("Board")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show_view(ViewKind::Kanban, cx)),
                            ),
                    )
                    .child(
                        Button::new("team-ov-auto")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Settings2)
                            .label("Automations")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_view(ViewKind::Automations, cx)
                            })),
                    )
                    .child(
                        Button::new("team-ov-bots")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Bot)
                            .label("Bots")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show_view(ViewKind::Bots, cx)),
                            ),
                    ),
            );
        drawer = drawer.child(pulse);
        drawer.into_any_element()
    }

    /// Inline approval cards at the top of the Team Room stream so `team-reply-*`
    /// and workspace runs requesting tool approval can be answered directly.
    fn render_team_approvals_banner(
        &self,
        approvals: &[(String, String, backend::Request)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut container = v_flex().px_4().pt_3().gap_2();
        for (ix, (session_id, source_label, req)) in approvals.iter().enumerate() {
            let req_id = req.id.clone();
            let sid = session_id.clone();
            let mut card = v_flex()
                .id(("team-approval", ix))
                .p_2p5()
                .gap_1p5()
                .radius_control()
                .bg(c::surface())
                .border_1()
                .border_color(c::yellow())
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .xsmall()
                                .text_color(c::yellow()),
                        )
                        .child(
                            div()
                                .text_meta()
                                .font_semibold()
                                .text_color(c::yellow())
                                .child(format!("Approval needed · {source_label}")),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_meta()
                                .font_medium()
                                .text_color(c::text())
                                .child(req.title.clone()),
                        ),
                );
            if !req.details.trim().is_empty() {
                card = card.child(
                    div()
                        .p_1p5()
                        .rounded_sm()
                        .bg(c::bg())
                        .font_family(MONO)
                        .text_meta()
                        .text_color(c::text_muted())
                        .child(req.details.chars().take(360).collect::<String>()),
                );
            }
            card = card.child(if req.status != "pending" {
                div()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child("Waiting for confirmation…")
                    .into_any_element()
            } else {
                h_flex()
                    .gap_1p5()
                    .flex_wrap()
                    .children(req.choices.iter().enumerate().map(|(ci, choice)| {
                        let c_id = choice.id.clone();
                        let r_id = req_id.clone();
                        let s_id = sid.clone();
                        let btn = Button::new(("team-req-choice", ix * 100 + ci))
                            .xsmall()
                            .label(choice.label.clone());
                        let btn = if choice.rule.is_none()
                            && matches!(choice.scope.as_str(), "once" | "turn")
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
                    }))
                    .into_any_element()
            });
            container = container.child(card);
        }
        container.into_any_element()
    }

    /// Small "Board" chip linking a message to its task.
    fn card_chip(&self, key: usize, title: String, cx: &mut Context<Self>) -> Button {
        Button::new(("team-msg-card", key))
            .ghost()
            .xsmall()
            .icon(IconName::LayoutDashboard)
            .label(clip(&title, 36))
            .on_click(cx.listener(|this, _, _, cx| this.show_view(ViewKind::Kanban, cx)))
    }

    fn author_accent(&self, bots: &[BotProfile], msg: &TeamMessage) -> Hsla {
        match bots.iter().find(|b| b.id == msg.author_id) {
            Some(bot) => bot_color(&bot.color),
            None if msg.author_id == "user" => c::accent(),
            None => c::yellow(),
        }
    }

    /// A chat message; `continued` drops the avatar/name header when it
    /// follows the same author's message.
    fn chat_row(
        &self,
        msg: &TeamMessage,
        bots: &[BotProfile],
        continued: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = msg_key(&msg.id);
        let accent = self.author_accent(bots, msg);
        let author_bot = bots.iter().find(|b| b.id == msg.author_id);
        let body = div().text_body().text_color(c::text()).child(
            TextView::markdown(("team-md", key), emphasize_mentions(&msg.text, bots))
                .style(markdown_style(cx))
                .selectable(true),
        );
        let mut content = v_flex().flex_1().min_w_0();
        if !continued {
            let mut meta = h_flex().gap_2().items_center().flex_wrap().child(
                div()
                    .text_body()
                    .font_semibold()
                    .text_color(if author_bot.is_some() {
                        accent
                    } else {
                        c::text()
                    })
                    .child(msg.author_name.clone()),
            );
            if let Some(bot) = author_bot.filter(|b| !b.role.trim().is_empty()) {
                meta = meta.child(
                    div()
                        .text_meta()
                        .text_color(c::text_muted())
                        .child(bot.role.clone()),
                );
            }
            meta = meta.child(
                div()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child(clock(msg.ts)),
            );
            if msg.card_id.is_some() {
                let title = msg.card_title.clone().unwrap_or_else(|| "task".to_owned());
                meta = meta.child(self.card_chip(key, title, cx));
            }
            if let Some(bot) = author_bot.filter(|b| b.enabled) {
                let reply_name = bot.name.clone();
                meta = meta.child(
                    Button::new(("team-reply-to", key))
                        .ghost()
                        .xsmall()
                        .label("@ Reply")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_mention(reply_name.clone(), window, cx);
                        })),
                );
            }
            content = content.child(meta);
        }
        content = content.child(body);
        h_flex()
            .id(("team-chat-row", key))
            .items_start()
            .gap_3()
            .px_4()
            .pt(px(if continued { 2. } else { 10. }))
            .pb(px(2.))
            .hover(|s| s.bg(c::surface()))
            .child(if continued {
                div().w(px(32.)).flex_none()
            } else {
                avatar(bot_initials(&msg.author_name), accent, 32.)
            })
            .child(content)
            .into_any_element()
    }

    /// A decision: highlighted callout card so choices stand out cleanly.
    fn decision_row(
        &self,
        msg: &TeamMessage,
        bots: &[BotProfile],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = msg_key(&msg.id);
        let accent = self.author_accent(bots, msg);
        let mut header = h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(Icon::new(IconName::CircleCheck).small().text_color(accent))
            .child(
                div()
                    .text_meta()
                    .font_semibold()
                    .font_family(MONO)
                    .text_color(accent)
                    .child("DECISION"),
            )
            .child(
                div()
                    .text_body()
                    .font_semibold()
                    .text_color(c::text())
                    .child(msg.author_name.clone()),
            )
            .child(
                div()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child(clock(msg.ts)),
            );
        if msg.card_id.is_some() {
            let title = msg.card_title.clone().unwrap_or_else(|| "task".to_owned());
            header = header.child(self.card_chip(key, title, cx));
        }
        div()
            .px_4()
            .py_1p5()
            .child(
                h_flex()
                    .items_stretch()
                    .radius_control()
                    .overflow_hidden()
                    .border_1()
                    .border_color(accent.opacity(0.45))
                    .bg(accent.opacity(0.07))
                    .child(div().w(px(3.)).flex_none().bg(accent))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .gap_1()
                            .child(header)
                            .child(
                                div().text_body().text_color(c::text()).child(
                                    TextView::markdown(
                                        ("team-md", key),
                                        emphasize_mentions(&msg.text, bots),
                                    )
                                    .style(markdown_style(cx))
                                    .selectable(true),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Runs, board moves, handoffs, system notes and errors: one crisp line each.
    fn activity_row(&self, msg: &TeamMessage, cx: &mut Context<Self>) -> AnyElement {
        let key = msg_key(&msg.id);
        let (icon, color, verb) = activity_style(&msg.kind);
        let thread_ix = msg.session_id.as_ref().and_then(|sid| {
            self.threads
                .iter()
                .position(|t| t.session.as_deref() == Some(sid.as_str()))
        });
        let mut row = h_flex()
            .id(("team-activity", key))
            .gap_2()
            .px_4()
            .py(px(3.))
            .items_center()
            .hover(|s| s.bg(c::surface()))
            .child(
                div()
                    .w(px(32.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(Icon::new(icon).xsmall().text_color(color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_meta()
                    .text_color(if msg.kind == "error" {
                        c::red()
                    } else {
                        c::text_muted()
                    })
                    .child(format!(
                        "{} · {verb} · {}",
                        msg.author_name,
                        clip(&msg.text, ACTIVITY_CHARS)
                    )),
            );
        if msg.card_id.is_some() {
            let title = msg.card_title.clone().unwrap_or_else(|| "task".to_owned());
            row = row.child(self.card_chip(key, title, cx));
        }
        if let Some(tix) = thread_ix {
            row = row.child(
                Button::new(("team-msg-chat", key))
                    .ghost()
                    .xsmall()
                    .label("Open")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(tix, cx);
                        this.show_view(ViewKind::Chat, cx);
                    })),
            );
        }
        row.child(
            div()
                .flex_none()
                .text_meta()
                .text_color(c::text_subtle())
                .child(clock(msg.ts)),
        )
        .into_any_element()
    }

    fn day_divider(label: String) -> AnyElement {
        h_flex()
            .px_4()
            .pt_3()
            .pb_1()
            .gap_3()
            .items_center()
            .child(div().flex_1().h(px(1.)).bg(c::border()))
            .child(
                div()
                    .text_meta()
                    .font_semibold()
                    .text_color(c::text_muted())
                    .child(label),
            )
            .child(div().flex_1().h(px(1.)).bg(c::border()))
            .into_any_element()
    }

    fn team_empty_state(
        &self,
        room_name: &str,
        bots: &[BotProfile],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled: Vec<&BotProfile> = bots.iter().filter(|b| b.enabled).collect();
        let mut card = v_flex()
            .m_4()
            .p_4()
            .gap_3()
            .radius_control()
            .bg(c::surface())
            .border_1()
            .border_color(c::border())
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_base()
                            .font_semibold()
                            .text_color(c::text())
                            .child(format!("#{room_name}")),
                    )
                    .child(
                        div()
                            .text_body()
                            .text_color(c::text_muted())
                            .child("Coordinate your bots in one place. @mention a bot to get a live reply here, track team decisions in the Overview panel, or switch to Activity for mirrored runs and board updates."),
                    ),
            );

        if let Some(primary) = enabled.first() {
            let p1 = format!(
                "@{} what should we prioritize next on the board?",
                primary.name
            );
            let p2 = if let Some(second) = enabled.get(1) {
                format!(
                    "@{} @{} align on the next task and agree on who owns each part.",
                    primary.name, second.name
                )
            } else {
                format!(
                    "@{} review the current workspace state and propose our next concrete decision.",
                    primary.name
                )
            };
            let p3 = format!(
                "@{} summarize any open risks or blockers we should tackle first.",
                primary.name
            );
            let starters = [
                ("Triage the board", p1),
                ("Plan with the team", p2),
                ("Surface risks & blockers", p3),
            ];
            card = card.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .children(
                        starters
                            .into_iter()
                            .enumerate()
                            .map(|(ix, (label, prompt))| {
                                Button::new(("team-starter", ix))
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .label(label)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.prefill_team_prompt(prompt.clone(), window, cx);
                                    }))
                            }),
                    ),
            );
        } else {
            card = card.child(
                h_flex().child(
                    Button::new("team-empty-bots")
                        .primary()
                        .small()
                        .icon(IconName::Bot)
                        .label("Create your first bot in Bots Studio")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_view(ViewKind::Bots, cx);
                        })),
                ),
            );
        }
        card.into_any_element()
    }

    /// Full Team Room panel (`ViewKind::Team`).
    pub(crate) fn team_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let bots = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default();
        let messages = self
            .team_view_data
            .as_ref()
            .map(|v| v.messages.clone())
            .unwrap_or_default();
        let replying_sessions: Vec<(String, String)> = self
            .team_view_data
            .as_ref()
            .map(|v| v.replying_sessions.clone())
            .unwrap_or_default();
        let warning = self.team_view_data.as_ref().and_then(|v| v.warning.clone());
        let approvals = self.team_pending_approvals(&bots);
        let working = bots.iter().filter(|b| self.bot_presence(&b.id).0).count();
        let enabled_count = bots.iter().filter(|b| b.enabled).count();
        let room_name = folder_name(&self.workspace_path());

        let draft_text = self.team_input.read(cx).value().to_owned();
        let draft_mentions: Vec<&BotProfile> = self
            .mentioned_bots(&bots, &draft_text)
            .into_iter()
            .take(3)
            .collect();

        // Top bar: room identity, live status pill, filter tabs, overview toggle.
        let mut header =
            h_flex()
                .h(px(46.))
                .flex_none()
                .px_4()
                .gap_2()
                .bg(c::surface())
                .border_b_1()
                .border_color(c::border())
                .items_center()
                .child(Icon::new(IconName::User).small().text_color(c::accent()))
                .child(
                    div()
                        .text_body()
                        .font_semibold()
                        .text_color(c::text())
                        .child(format!("#{room_name}")),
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
                        .child(div().size(px(6.)).rounded_full().bg(if working > 0 {
                            c::green()
                        } else {
                            c::text_subtle()
                        }))
                        .child(div().text_meta().text_color(c::text_muted()).child(
                            if working > 0 {
                                format!("{working} working")
                            } else {
                                format!("{enabled_count} ready")
                            },
                        )),
                );

        if !approvals.is_empty() {
            header = header.child(
                h_flex()
                    .px_2()
                    .py_0p5()
                    .gap_1()
                    .rounded_full()
                    .bg(c::yellow().opacity(0.15))
                    .border_1()
                    .border_color(c::yellow().opacity(0.6))
                    .items_center()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .xsmall()
                            .text_color(c::yellow()),
                    )
                    .child(div().text_meta().text_color(c::yellow()).child(format!(
                        "{} approval{}",
                        approvals.len(),
                        if approvals.len() == 1 { "" } else { "s" }
                    ))),
            );
        }

        let overview_btn = Button::new("team-toggle-overview")
            .xsmall()
            .icon(IconName::PanelRight)
            .label("Overview");
        let overview_btn = if self.team_overview_open {
            overview_btn.primary()
        } else {
            overview_btn.ghost()
        };

        header = header
            .child(div().flex_1())
            .child(overview_btn.on_click(cx.listener(|this, _, _, cx| {
                this.team_overview_open = !this.team_overview_open;
                cx.notify();
            })))
            .child(
                Button::new("team-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .disabled(self.team_loading)
                    .on_click(cx.listener(|this, _, _, cx| this.open_team(cx))),
            )
            .child(
                Button::new("team-clear")
                    .ghost()
                    .xsmall()
                    .label(if self.team_confirm_clear {
                        "Confirm clear"
                    } else {
                        "Clear"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.clear_team_room(cx))),
            );

        // Clean filter strip + active bot focus chip.
        let mut filters = h_flex()
            .flex_none()
            .px_3()
            .py_1p5()
            .gap_1()
            .flex_wrap()
            .items_center()
            .border_b_1()
            .border_color(c::border())
            .children(TeamFilter::ALL.into_iter().enumerate().map(|(ix, f)| {
                let count = messages.iter().filter(|m| f.matches(&m.kind)).count();
                let label = if count > 0 {
                    format!("{} {count}", f.label())
                } else {
                    f.label().to_owned()
                };
                let btn = Button::new(("team-filter", ix)).xsmall().label(label);
                let btn = if self.team_filter == f {
                    btn.primary()
                } else {
                    btn.ghost()
                };
                btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.team_filter = f;
                    this.team_scroll.scroll_to_bottom();
                    cx.notify();
                }))
            }));

        if let Some(bot_id) = self.team_bot_filter.as_deref() {
            let bot_name = bots
                .iter()
                .find(|b| b.id == bot_id)
                .map(|b| b.name.clone())
                .unwrap_or_else(|| "Bot".into());
            filters = filters.child(div().flex_1()).child(
                h_flex()
                    .px_2()
                    .py_0p5()
                    .gap_1()
                    .rounded_full()
                    .bg(c::element())
                    .border_1()
                    .border_color(c::accent().opacity(0.5))
                    .items_center()
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::accent())
                            .child(format!("Focused: @{bot_name}")),
                    )
                    .child(
                        Button::new("team-clear-bot-filter")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.team_bot_filter = None;
                                cx.notify();
                            })),
                    ),
            );
        }

        // Main chat feed.
        let mut feed = v_flex()
            .id("team-scroll")
            .track_scroll(&self.team_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_3();
        if let Some(warn) = warning {
            feed = feed.child(
                div()
                    .m_3()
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
        if !approvals.is_empty() {
            feed = feed.child(self.render_team_approvals_banner(&approvals, cx));
        }

        let filtered: Vec<&TeamMessage> = messages
            .iter()
            .filter(|m| {
                self.team_filter.matches(&m.kind)
                    && self.team_bot_filter.as_deref().is_none_or(|bid| {
                        m.author_id == bid || m.mentions.iter().any(|id| id == bid)
                    })
            })
            .collect();

        if messages.is_empty() {
            feed = feed.child(self.team_empty_state(&room_name, &bots, cx));
        } else if filtered.is_empty() {
            let empty_msg = if self.team_bot_filter.is_some() {
                "No messages matching this bot under the current tab."
            } else if self.team_filter == TeamFilter::Chat {
                "No chat messages yet. Switch to All or Activity to see mirrored runs, or @mention a bot below."
            } else {
                "Nothing under this filter yet."
            };
            feed = feed.child(
                div()
                    .p_4()
                    .text_body()
                    .text_color(c::text_muted())
                    .child(empty_msg),
            );
        }

        let mut prev: Option<&TeamMessage> = None;
        let mut prev_day = None;
        for msg in filtered {
            let day = local_date(msg.ts);
            if day != prev_day {
                if let Some(d) = day {
                    feed = feed.child(Self::day_divider(day_label(d)));
                }
                prev_day = day;
                prev = None;
            }
            let row = match msg.kind.as_str() {
                "chat" => {
                    let continued = prev.is_some_and(|p| {
                        p.kind == "chat"
                            && p.author_id == msg.author_id
                            && msg.ts.saturating_sub(p.ts) <= GROUP_WINDOW
                            && msg.card_id.is_none()
                    });
                    self.chat_row(msg, &bots, continued, cx)
                }
                "decision" => self.decision_row(msg, &bots, cx),
                _ => self.activity_row(msg, cx),
            };
            feed = feed.child(row);
            prev = Some(msg);
        }

        // Active replying indicators with Stop control.
        for (ix, (sid, bot_id)) in replying_sessions.iter().enumerate() {
            let Some(bot) = bots.iter().find(|b| b.id == *bot_id) else {
                continue;
            };
            let stop_sid = sid.clone();
            feed = feed.child(
                h_flex()
                    .id(("team-replying", ix))
                    .px_4()
                    .pt_2()
                    .gap_3()
                    .items_center()
                    .child(avatar(
                        bot_initials(&bot.name),
                        bot_color(&bot.color).opacity(0.65),
                        32.,
                    ))
                    .child(
                        div()
                            .text_body()
                            .italic()
                            .text_color(c::text_muted())
                            .child(format!("{} is replying…", bot.name)),
                    )
                    .child(
                        Button::new(("team-stop-reply", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Square)
                            .label("Stop")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.stop_team_reply(stop_sid.clone(), cx);
                            })),
                    ),
            );
        }

        // Smart Composer with live target pills & wake preview.
        let mut composer = v_flex()
            .flex_none()
            .px_3()
            .pt_2()
            .pb_3()
            .gap_2()
            .border_t_1()
            .border_color(c::border())
            .bg(c::surface());
        if let Some((msg, is_err)) = self.team_notice.clone() {
            let tone = if is_err { c::red() } else { c::green() };
            composer = composer.child(
                h_flex()
                    .px_2p5()
                    .py_1()
                    .gap_2()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(tone)
                    .items_center()
                    .child(div().flex_1().text_meta().text_color(tone).child(msg))
                    .child(
                        Button::new("team-notice-dismiss")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.team_notice = None;
                                this.team_confirm_clear = false;
                                cx.notify();
                            })),
                    ),
            );
        }

        let enabled_bots: Vec<&BotProfile> = bots.iter().filter(|b| b.enabled).collect();
        let wake_preview = if draft_mentions.is_empty() {
            (
                "Room note only · @mention a bot for a live reply".to_owned(),
                c::text_subtle(),
            )
        } else {
            let names = draft_mentions
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            (format!("Will wake: {names}"), c::green())
        };

        let mut mention_bar = h_flex().gap_1().flex_wrap().items_center().children(
            enabled_bots.iter().enumerate().map(|(ix, bot)| {
                let name = bot.name.clone();
                let active = draft_mentions.iter().any(|m| m.id == bot.id);
                let btn = Button::new(("team-composer-mention", ix))
                    .xsmall()
                    .label(format!("@{}", bot.name));
                let btn = if active { btn.primary() } else { btn.ghost() };
                btn.on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_mention(name.clone(), window, cx);
                }))
            }),
        );
        if enabled_bots.len() > 1 {
            let team_names: Vec<String> = enabled_bots
                .iter()
                .take(3)
                .map(|b| b.name.clone())
                .collect();
            mention_bar = mention_bar.child(
                Button::new("team-mention-all")
                    .ghost()
                    .xsmall()
                    .label("+ Team")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let mut cur = this.team_input.read(cx).value().to_string();
                        for name in &team_names {
                            if !text_mentions_name(&cur, name) {
                                let sep = if cur.is_empty() || cur.ends_with(' ') {
                                    ""
                                } else {
                                    " "
                                };
                                cur = format!("{cur}{sep}@{name} ");
                            }
                        }
                        this.team_input
                            .update(cx, |s, cx| s.set_value(cur, window, cx));
                        this.team_input.update(cx, |s, cx| s.focus(window, cx));
                        cx.notify();
                    })),
            );
        }
        mention_bar = mention_bar.child(div().flex_1()).child(
            div()
                .text_meta()
                .text_color(wake_preview.1)
                .child(wake_preview.0),
        );

        composer = composer.child(mention_bar).child(
            h_flex()
                .gap_2()
                .items_end()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Textarea::new(&self.team_input).appearance(true)),
                )
                .child(
                    Button::new("team-send")
                        .primary()
                        .small()
                        .label("Send")
                        .disabled(draft_text.trim().is_empty())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.send_team_message(window, cx)),
                        ),
                ),
        );

        let mut body = h_flex()
            .flex_1()
            .min_h_0()
            .child(self.team_roster_rail(&bots, &draft_mentions, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(filters)
                    .child(feed)
                    .child(composer),
            );
        if self.team_overview_open {
            body = body.child(self.team_overview_drawer(
                &bots,
                &messages,
                &approvals,
                &replying_sessions,
                cx,
            ));
        }

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(body)
            .into_any_element()
    }
}
