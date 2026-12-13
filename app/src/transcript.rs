//! The thread transcript as its own entity, so the workspace can embed it as a
//! cached view: composer caret blinks and chrome hovers then repaint without
//! re-rendering every visible markdown row.
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::message_scroller::{MessageScroller, MessageScrollerState};

use crate::motion;
use crate::sample::ToolState;
use crate::{markdown_style, palette as c, render_entry, sample::Entry, CONTENT_WIDTH};

/// Emitted when the user interacts with a transcript entry (open file, diff, copy notice).
pub enum TranscriptEvent {
    OpenFile(String),
    OpenFileAt(String, usize),
    OpenPreview(String),
    SendPrompt(String),
    OpenDiff,
    /// Put an earlier prompt back into the composer for editing.
    EditMessage(String),
    Notice(String),
}

impl EventEmitter<TranscriptEvent> for Transcript {}

pub struct Transcript {
    entries: Rc<Vec<Entry>>,
    expanded_rows: Rc<HashSet<usize>>,
    scroller: Entity<MessageScrollerState>,
    /// The agent is working on this thread: the last row shows working dots
    /// unless it already shows its own spinner.
    busy: bool,
}

impl Transcript {
    pub fn new(entries: Vec<Entry>, cx: &mut Context<Self>) -> Self {
        let count = entries.len();
        Self {
            entries: Rc::new(entries),
            expanded_rows: Rc::new(HashSet::new()),
            scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
            busy: false,
        }
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if self.busy == busy {
            return;
        }
        self.busy = busy;
        let count = self.entries.len();
        if count > 0 {
            self.scroller.update(cx, |s, cx| {
                s.remeasure_items(count - 1..count, cx);
                if busy {
                    s.scroll_to_end(cx);
                }
            });
        }
        cx.notify();
    }

    pub fn set_entries(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let count = entries.len();
        self.entries = Rc::new(entries);
        self.expanded_rows = Rc::new(HashSet::new());
        self.scroller.update(cx, |s, cx| s.reset(count, cx));
        cx.notify();
    }

    /// Replaces row `ix` in place, e.g. a streaming reply or a finished tool.
    pub fn replace(&mut self, ix: usize, entry: Entry, cx: &mut Context<Self>) {
        let is_last = ix + 1 == self.entries.len();
        if let Some(slot) = Rc::make_mut(&mut self.entries).get_mut(ix) {
            *slot = entry;
            self.scroller.update(cx, |s, cx| {
                s.remeasure_items(ix..ix + 1, cx);
                if is_last {
                    s.scroll_to_end(cx);
                }
            });
            cx.notify();
        }
    }

    pub fn append(&mut self, added: Vec<Entry>, cx: &mut Context<Self>) {
        let count = added.len();
        Rc::make_mut(&mut self.entries).extend(added);
        self.scroller.update(cx, |s, cx| {
            s.append(count, cx);
            s.scroll_to_end(cx);
        });
        cx.notify();
    }

    pub(crate) fn toggle_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let expanded = Rc::make_mut(&mut self.expanded_rows);
        if !expanded.remove(&ix) {
            expanded.insert(ix);
        }
        self.scroller.update(cx, |s, cx| {
            s.remeasure_items(ix..ix + 1, cx);
        });
        cx.notify();
    }

    pub(crate) fn copy_text(&mut self, text: String, label: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.emit(TranscriptEvent::Notice(format!(
            "Copied {label} to clipboard."
        )));
    }

    pub(crate) fn emit_open_file(&mut self, path: String, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::OpenFile(path));
    }

    pub(crate) fn emit_open_file_at(&mut self, path: String, line: usize, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::OpenFileAt(path, line));
    }

    pub(crate) fn emit_open_preview(&mut self, target: String, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::OpenPreview(target));
    }

    pub(crate) fn emit_send_prompt(&mut self, prompt: String, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::SendPrompt(prompt));
    }

    pub(crate) fn emit_open_diff(&mut self, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::OpenDiff);
    }

    pub(crate) fn emit_edit_message(&mut self, text: String, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::EditMessage(text));
    }
}

/// Extracts `(language, code)` for the first fenced code block in a Markdown reply.
pub(crate) fn extract_first_code_block(md: &str) -> Option<(String, String)> {
    let mut lines = md.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_owned();
            let mut body = Vec::new();
            for next in lines.by_ref() {
                if next.trim_start().starts_with("```") {
                    let code = body.join("\n");
                    if !code.trim().is_empty() {
                        return Some((lang, code));
                    }
                    break;
                }
                body.push(next);
            }
        }
    }
    None
}

/// Extracts `(file_path, is_edit_tool)` from a tool card title like
/// `"edit_file  app/src/main.rs"` or `"read_file  README.md"`.
/// Adds what a tool acted on to its title ("read_file  README.md") when the
/// runner sent no `detail`: from the input's usual argument names, else from
/// a backticked name on the output's first line ("Read text file `x`.").
pub(crate) fn titled_with_target(title: &str, input: &str, output: &str) -> Option<String> {
    if title.contains("  ") {
        return None;
    }
    const KEYS: [&str; 10] = [
        "path",
        "file_path",
        "filePath",
        "file",
        "target_file",
        "command",
        "cmd",
        "pattern",
        "query",
        "url",
    ];
    let from_input = serde_json::from_str::<serde_json::Value>(input)
        .ok()
        .and_then(|value| {
            KEYS.iter()
                .find_map(|key| value.get(key)?.as_str().map(str::to_owned))
        });
    let from_output = || {
        let line = output.lines().next()?;
        let (_, rest) = line.split_once('`')?;
        let (name, _) = rest.split_once('`')?;
        Some(name.to_owned())
    };
    let target = from_input.or_else(from_output)?;
    let target = target.lines().next()?.trim();
    if target.is_empty() {
        return None;
    }
    let target: String = if target.chars().count() > 120 {
        target.chars().take(119).chain(['…']).collect()
    } else {
        target.to_owned()
    };
    Some(format!("{title}  {target}"))
}

/// Agents link files by absolute path, and a Windows path usually has a space
/// ("…\VelumCode 2.0\…"), which ends a Markdown link target: the link then
/// shows as raw `[name](C:\…)` text. Wraps such targets in `<…>`, the form
/// CommonMark allows for them. `None` when nothing needs it.
pub(crate) fn bracket_spaced_link_targets(md: &str) -> Option<String> {
    if !md.contains("](") {
        return None;
    }
    let mut out = String::with_capacity(md.len() + 16);
    let mut changed = false;
    let mut in_fence = false;
    for line in md.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        if in_fence || !line.contains("](") {
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(at) = rest.find("](") {
            let (head, tail) = rest.split_at(at + 2);
            out.push_str(head);
            let Some(close) = tail.find(')') else {
                rest = tail;
                break;
            };
            let target = &tail[..close];
            if target.contains(' ') && !target.starts_with('<') && !target.contains('"') {
                out.push('<');
                out.push_str(target);
                out.push('>');
                changed = true;
            } else {
                out.push_str(target);
            }
            rest = &tail[close..];
        }
        out.push_str(rest);
    }
    changed.then_some(out)
}

/// The local file a clicked Markdown link points at, if it is one rather
/// than a web address: `C:\…`, `/…`, `./…`, `src/x.rs`, `file:///…`, plus
/// the 1-based line a `path:12`, `path:12:3`, or `path#L12` suffix names,
/// if any. Agents emit
/// all of these, plus the `/C:/…` form (leading slash before the drive
/// letter) that Markdown link targets for absolute Windows paths take.
pub(crate) fn local_link_target(url: &str) -> Option<(String, Option<usize>)> {
    let url = url.trim().trim_start_matches('<').trim_end_matches('>');
    let path = match url.strip_prefix("file://") {
        // `file:///C:/…` and `file://C:/…` both name the same local file.
        Some(rest) => rest.trim_start_matches('/'),
        None if url.contains("://") || url.starts_with("mailto:") => return None,
        None => url,
    };
    let (path, anchor_line) = match path.split_once('#') {
        Some((head, anchor)) => {
            let line = anchor
                .trim_start_matches(['L', 'l'])
                .split(':')
                .next()
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| *n > 0);
            (head, line)
        }
        None => (path, None),
    };
    let mut path = path.replace("%20", " ");
    // `/C:/…` (or `/C:\…`): the leading slash is link syntax, not the path.
    if path.len() > 2
        && path.starts_with('/')
        && path.as_bytes()[2] == b':'
        && path.as_bytes()[1].is_ascii_alphabetic()
    {
        path.remove(0);
    }
    // Trailing `:line` or `:line:col`, taking care not to eat the drive colon.
    // Suffixes come off last-first (`:col` before `:line`), so keep them all.
    let mut line = anchor_line;
    let mut suffixes = Vec::new();
    for _ in 0..2 {
        let Some(colon) = path.rfind(':') else { break };
        if colon <= 1 || path[colon + 1..].is_empty() {
            break;
        }
        let Ok(n) = path[colon + 1..].parse::<usize>() else {
            break;
        };
        suffixes.push(n);
        path.truncate(colon);
    }
    if line.is_none() {
        // One suffix is the line; with two, the earlier one is.
        line = suffixes.last().copied().filter(|n| *n > 0);
    }
    let drive =
        path.len() > 2 && path.as_bytes()[1] == b':' && path.as_bytes()[0].is_ascii_alphabetic();
    let pathlike = drive || path.contains('/') || path.contains('\\') || path.contains('.');
    (!path.is_empty() && pathlike).then_some((path, line))
}

pub(crate) fn extract_tool_target(title: &str) -> Option<(String, bool)> {
    let (name, detail) = title.split_once("  ")?;
    let lower = name.trim().to_ascii_lowercase();
    let is_edit = lower.contains("edit")
        || lower.contains("write")
        || lower.contains("patch")
        || lower.contains("replace")
        || lower.contains("create");
    let is_read = lower.contains("read") || lower.contains("inspect") || lower.contains("view");
    if !is_edit && !is_read {
        return None;
    }
    let token = detail
        .split_whitespace()
        .next()?
        .trim_matches(|ch: char| matches!(ch, '"' | '\'' | '`' | ',' | ';'));
    if token.is_empty() || token.starts_with('-') || token.contains("://") {
        return None;
    }
    let looks_like_path = token.contains('/') || token.contains('\\') || token.contains('.');
    looks_like_path.then(|| (token.to_owned(), is_edit))
}

/// Extracts a concise single-line summary from a thinking block so collapsed
/// thinking rows render like Hermes Desktop ("Thought for 6s  Summary…").
pub(crate) fn thinking_summary(body: &str) -> Option<String> {
    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches(|ch: char| matches!(ch, '#' | '*' | '-' | '>' | '`' | ' '))
            .trim_end_matches(|ch: char| matches!(ch, '*' | '`' | ' '))
            .trim();
        if cleaned.is_empty() {
            continue;
        }
        let clipped: String = if cleaned.chars().count() > 74 {
            cleaned.chars().take(73).chain(['…']).collect()
        } else {
            cleaned.to_owned()
        };
        return Some(clipped);
    }
    None
}

/// Shortens verbose absolute file paths to their trailing 3 segments for
/// compact single-line activity rows while leaving commands and URLs intact.
pub(crate) fn shorten_display_path(target: &str) -> String {
    let trimmed = target.trim();
    if trimmed.is_empty() || trimmed.contains("://") || trimmed.contains(' ') && !trimmed.contains('\\') && !trimmed.starts_with('/') {
        return trimmed.to_owned();
    }
    let normalized = trimmed.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() > 3 {
        parts[parts.len() - 3..].join("/")
    } else {
        normalized
    }
}

/// Maps raw tool names into natural Hermes-style activity verbs ("Read", "Ran",
/// "Searched", "Edited", "Wrote", "Loaded skill", ...) plus a clean target.
pub(crate) fn humanize_tool_label(
    tool_name: &str,
    tool_target: Option<&str>,
) -> (String, Option<String>) {
    let raw = tool_name.trim();
    let lower = raw.to_ascii_lowercase();
    let base = lower.rsplit("__").next().unwrap_or(&lower);
    let clean_target = tool_target.map(str::trim).filter(|t| !t.is_empty());

    let (verb, shorten_path) = match base {
        "read_file" | "read" | "view_file" | "inspect_file" | "cat" => ("Read", true),
        "write_file" | "create_file" | "write" => ("Wrote", true),
        "patch" | "edit_file" | "edit" | "replace" | "update_file" | "apply_patch" => {
            ("Edited", true)
        }
        "search_files" | "grep" | "ripgrep" | "glob" | "find_files" | "find" => ("Searched", false),
        "terminal" | "bash" | "shell" | "run_command" | "exec" | "powershell" | "cmd" => {
            ("Ran", false)
        }
        "web_search" => ("Searched web", false),
        "web_extract" | "web_fetch" | "fetch_url" | "fetch" => ("Fetched", false),
        "skill_view" | "load_skill" => ("Loaded skill", false),
        "session_search" => ("Searched sessions", false),
        "todo_list" => ("Updated plan", false),
        _ if base.contains("read") || base.contains("view") => ("Read", true),
        _ if base.contains("edit") || base.contains("patch") || base.contains("replace") => {
            ("Edited", true)
        }
        _ if base.contains("write") || base.contains("create") => ("Wrote", true),
        _ if base.contains("terminal")
            || base.contains("bash")
            || base.contains("shell")
            || base.contains("command")
            || base.contains("exec") =>
        {
            ("Ran", false)
        }
        _ if base.contains("search") || base.contains("grep") || base.contains("glob") => {
            ("Searched", false)
        }
        _ => {
            let pretty = base.replace('_', " ");
            let mut chars = pretty.chars();
            let titled = match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => raw.to_owned(),
            };
            let target = clean_target.map(|t| {
                if t.contains('\\') || t.starts_with('/') {
                    shorten_display_path(t)
                } else {
                    t.to_owned()
                }
            });
            return (titled, target);
        }
    };

    let target = clean_target.map(|t| {
        if shorten_path {
            shorten_display_path(t)
        } else {
            t.to_owned()
        }
    });
    (verb.to_owned(), target)
}

impl Render for Transcript {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let md_style = Rc::new(markdown_style(cx));
        let entries = self.entries.clone();
        let expanded_rows = self.expanded_rows.clone();
        // Working label only where nothing else shows activity: a running tool
        // or an unfinished thinking row already has its own spinner.
        let show_working = self.busy
            && !matches!(
                self.entries.last(),
                Some(Entry::Tool {
                    state: ToolState::Running,
                    ..
                }) | Some(Entry::Thinking {
                    duration_ms: None,
                    ..
                })
            );
        let entity = cx.entity().downgrade();
        // The scroller pads every row (px_3, 32px below); entries own their spacing.
        let mut rows = StyleRefinement::default();
        rows.padding.left = Some(px(0.).into());
        rows.padding.right = Some(px(0.).into());
        rows.padding.bottom = Some(px(0.).into());
        div()
            .relative()
            .size_full()
            .bg(c::bg())
            .child(
                MessageScroller::new("transcript", self.scroller.clone(), move |ix, _, _| {
                    let expanded = expanded_rows.contains(&ix);
                    let is_last = ix + 1 == entries.len();
                    let body = div()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .child(render_entry(
                            ix,
                            &entries[ix],
                            expanded,
                            &md_style,
                            entity.clone(),
                        ))
                        .when(is_last && show_working, |d| {
                            d.child(
                                div()
                                    .pt_3()
                                    .text_size(px(13.))
                                    .child(motion::shimmer_label("Working…", c::accent())),
                            )
                        });
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .px_6()
                        .when(is_last, |d| d.pb_4())
                        .child(if is_last {
                            // The newest row fades in; earlier ones are already settled.
                            motion::fade_in(("transcript-row-in", ix), body).into_any_element()
                        } else {
                            body.into_any_element()
                        })
                })
                .with_row_style(rows)
                .with_bottom_fade(c::bg()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        bracket_spaced_link_targets, extract_first_code_block, extract_tool_target,
        humanize_tool_label, local_link_target, shorten_display_path,
        thinking_summary, titled_with_target,
    };

    #[test]
    fn spaced_link_targets_get_angle_brackets() {
        let md = "[a.rs](C:\\Velum Code 2.0\\a.rs) and [b](https://x.dev/b)";
        assert_eq!(
            bracket_spaced_link_targets(md).as_deref(),
            Some("[a.rs](<C:\\Velum Code 2.0\\a.rs>) and [b](https://x.dev/b)")
        );
        assert_eq!(bracket_spaced_link_targets("[b](https://x.dev/b)"), None);
        // Already bracketed, titled, or inside a code fence: left alone.
        assert_eq!(bracket_spaced_link_targets("[a](<x y>)"), None);
        assert_eq!(bracket_spaced_link_targets("[a](x \"title\")"), None);
        assert_eq!(bracket_spaced_link_targets("```\n[a](x y)\n```\n"), None);
    }

    #[test]
    fn local_links_are_told_from_web_links() {
        let path = |url: &str| local_link_target(url).map(|(path, _)| path);
        assert_eq!(path("C:\\a b\\c.rs").as_deref(), Some("C:\\a b\\c.rs"));
        assert_eq!(path("app/src/ui.rs#L12").as_deref(), Some("app/src/ui.rs"));
        assert_eq!(
            path("file:///C:/a%20b/c.rs").as_deref(),
            Some("C:/a b/c.rs")
        );
        assert_eq!(local_link_target("https://x.dev/a.rs"), None);
        assert_eq!(local_link_target("mailto:a@b.c"), None);
        assert_eq!(local_link_target("#section"), None);
    }

    #[test]
    fn local_link_targets_carry_line_numbers() {
        // The `/C:/…` absolute-path form agents link files with, percent
        // encoding and all, with a `:line` suffix.
        assert_eq!(
            local_link_target("/C:/Velum%20Code%202.0/app/src/ui.rs:54"),
            Some(("C:/Velum Code 2.0/app/src/ui.rs".into(), Some(54)))
        );
        assert_eq!(
            local_link_target("C:\\a b\\c.rs:12:3"),
            Some(("C:\\a b\\c.rs".into(), Some(12)))
        );
        assert_eq!(
            local_link_target("app/src/ui.rs#L12"),
            Some(("app/src/ui.rs".into(), Some(12)))
        );
        assert_eq!(
            local_link_target("app/src/ui.rs"),
            Some(("app/src/ui.rs".into(), None))
        );
        // A web commit link stays a web link, line-looking tail or not.
        assert_eq!(local_link_target("https://x.dev/commit/3d855bd"), None);
    }

    #[test]
    fn tool_titles_gain_their_target() {
        // From the input's argument names.
        assert_eq!(
            titled_with_target("read_file", r#"{"path": "src/main.rs"}"#, "").as_deref(),
            Some("read_file  src/main.rs")
        );
        assert_eq!(
            titled_with_target("bash", "{\"command\": \"cargo test\\nmore\"}", "").as_deref(),
            Some("bash  cargo test")
        );
        // From a backticked name on the output's first line.
        assert_eq!(
            titled_with_target("read_file", "", "Read text file `README.md`.\n1|x").as_deref(),
            Some("read_file  README.md")
        );
        // A title that already names its target stays as it is.
        assert_eq!(titled_with_target("read_file  a.rs", "", "`b.rs`"), None);
        assert_eq!(titled_with_target("think", "", "nothing here"), None);
        // And it still opens as a file.
        let title = titled_with_target("read_file", "", "Read `README.md`.").unwrap();
        assert_eq!(
            extract_tool_target(&title),
            Some(("README.md".into(), false))
        );
    }

    #[test]
    fn parses_file_targets_from_tool_titles() {
        assert_eq!(
            extract_tool_target("edit_file  app/src/main.rs"),
            Some(("app/src/main.rs".into(), true))
        );
        assert_eq!(
            extract_tool_target("read_file  Cargo.toml"),
            Some(("Cargo.toml".into(), false))
        );
        assert_eq!(extract_tool_target("run_command  cargo test"), None);
    }

    #[test]
    fn extracts_first_fenced_code_block() {
        let md = "Here is a fix:\n```rust\nfn main() {}\n```\nDone.";
        assert_eq!(
            extract_first_code_block(md),
            Some(("rust".into(), "fn main() {}".into()))
        );
        assert_eq!(extract_first_code_block("Plain text only."), None);
    }

    #[test]
    fn summarizes_thinking_and_humanizes_tools() {
        assert_eq!(
            thinking_summary("\n  **Inspecting VelumCode chat layout**\nSecond line"),
            Some("Inspecting VelumCode chat layout".into())
        );
        assert_eq!(thinking_summary("   \n```\n"), None);

        assert_eq!(
            shorten_display_path(r"C:\Users\c0dec\OneDrive\Desktop\VelumCode 2.0\app\src\workspace\chrome.rs"),
            "src/workspace/chrome.rs"
        );
        assert_eq!(
            shorten_display_path("https://hermes-agent.nousresearch.com/docs"),
            "https://hermes-agent.nousresearch.com/docs"
        );

        assert_eq!(
            humanize_tool_label("read_file", Some(r"C:\repo\app\src\main.rs")),
            ("Read".into(), Some("app/src/main.rs".into()))
        );
        assert_eq!(
            humanize_tool_label("terminal", Some("cargo test --workspace")),
            ("Ran".into(), Some("cargo test --workspace".into()))
        );
        assert_eq!(
            humanize_tool_label("mcp__velum__gojo_pull_scripts", None),
            ("Gojo pull scripts".into(), None)
        );
    }
}
