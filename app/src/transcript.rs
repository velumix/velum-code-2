//! The thread transcript as its own entity, so the workspace can embed it as a
//! cached view: composer caret blinks and chrome hovers then repaint without
//! re-rendering every visible markdown row.
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    message_scroller::{MessageScroller, MessageScrollerState},
    Icon, IconName, Sizable as _,
};

use crate::motion;
use crate::sample::ToolState;
use crate::ui::UiStyled as _;
use crate::{markdown_style, palette as c, render_entry, sample::Entry, CONTENT_WIDTH};

/// Emitted when the user interacts with a transcript entry (open file, diff, copy notice).
pub enum TranscriptEvent {
    OpenFile(String),
    OpenDiff,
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

    pub(crate) fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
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

    pub(crate) fn emit_open_diff(&mut self, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::OpenDiff);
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
/// than a web address: `C:\…`, `/…`, `./…`, `src/x.rs`, `file:///…`, with
/// any `#L12` anchor dropped.
pub(crate) fn local_link_path(url: &str) -> Option<String> {
    let url = url.trim();
    let path = match url.strip_prefix("file://") {
        Some(rest) => rest.trim_start_matches('/'),
        None if url.contains("://") || url.starts_with("mailto:") => return None,
        None => url,
    };
    let path = path.split('#').next()?.replace("%20", " ");
    let drive =
        path.len() > 2 && path.as_bytes()[1] == b':' && path.as_bytes()[0].is_ascii_alphabetic();
    let pathlike = drive || path.contains('/') || path.contains('\\') || path.contains('.');
    (!path.is_empty() && pathlike).then_some(path)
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

impl Render for Transcript {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let md_style = Rc::new(markdown_style(cx));
        let entries = self.entries.clone();
        let expanded_rows = self.expanded_rows.clone();
        let show_jump = self.entries.len() > 2;
        // Working dots only where nothing else shows activity: a running tool
        // or an unfinished thinking row already has its own spinner.
        let show_dots = self.busy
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
                        .when(is_last && show_dots, |d| {
                            d.child(
                                div()
                                    .pt_3()
                                    .child(motion::working_dots("transcript-working", c::accent())),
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
            .when(show_jump, |d| {
                d.child(
                    div()
                        .id("transcript-jump-bottom")
                        .absolute()
                        .right_4()
                        .bottom_3()
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .border_1()
                        .border_color(c::border_strong())
                        .bg(c::elevated())
                        .shadow_md()
                        .cursor_pointer()
                        .text_meta()
                        .text_color(c::text_muted())
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        .on_click(cx.listener(|this, _, _, cx| this.scroll_to_bottom(cx)))
                        .child(Icon::new(IconName::ArrowDown).xsmall()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        bracket_spaced_link_targets, extract_first_code_block, extract_tool_target,
        local_link_path, titled_with_target,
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
        assert_eq!(
            local_link_path("C:\\a b\\c.rs").as_deref(),
            Some("C:\\a b\\c.rs")
        );
        assert_eq!(
            local_link_path("app/src/ui.rs#L12").as_deref(),
            Some("app/src/ui.rs")
        );
        assert_eq!(
            local_link_path("file:///C:/a%20b/c.rs").as_deref(),
            Some("C:/a b/c.rs")
        );
        assert_eq!(local_link_path("https://x.dev/a.rs"), None);
        assert_eq!(local_link_path("mailto:a@b.c"), None);
        assert_eq!(local_link_path("#section"), None);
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
}
