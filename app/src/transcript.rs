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
    use super::{extract_first_code_block, extract_tool_target};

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
