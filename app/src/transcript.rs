//! The thread transcript as its own entity, so the workspace can embed it as a
//! cached view: composer caret blinks and chrome hovers then repaint without
//! re-rendering every visible markdown row.
use std::rc::Rc;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::message_scroller::{MessageScroller, MessageScrollerState};

use crate::{markdown_style, palette as c, render_entry, sample::Entry, CONTENT_WIDTH};

/// Emitted when the user clicks a file-open or diff action on an agent tool card.
pub enum TranscriptEvent {
    OpenFile(String),
    OpenDiff,
}

impl EventEmitter<TranscriptEvent> for Transcript {}

pub struct Transcript {
    entries: Rc<Vec<Entry>>,
    scroller: Entity<MessageScrollerState>,
}

impl Transcript {
    pub fn new(entries: Vec<Entry>, cx: &mut Context<Self>) -> Self {
        let count = entries.len();
        Self {
            entries: Rc::new(entries),
            scroller: cx.new(|cx| MessageScrollerState::new(count, cx)),
        }
    }

    pub fn set_entries(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let count = entries.len();
        self.entries = Rc::new(entries);
        self.scroller.update(cx, |s, cx| s.reset(count, cx));
        cx.notify();
    }

    /// Replaces row `ix` in place, e.g. a streaming reply or a finished tool.
    pub fn replace(&mut self, ix: usize, entry: Entry, cx: &mut Context<Self>) {
        if let Some(slot) = Rc::make_mut(&mut self.entries).get_mut(ix) {
            *slot = entry;
            self.scroller.update(cx, |s, cx| {
                s.remeasure_items(ix..ix + 1, cx);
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

    pub(crate) fn emit_open_file(&mut self, path: String, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::OpenFile(path));
    }

    pub(crate) fn emit_open_diff(&mut self, cx: &mut Context<Self>) {
        cx.emit(TranscriptEvent::OpenDiff);
    }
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
        let entity = cx.entity().downgrade();
        // The scroller pads every row (px_3, 32px below); entries own their spacing.
        let mut rows = StyleRefinement::default();
        rows.padding.left = Some(px(0.).into());
        rows.padding.right = Some(px(0.).into());
        rows.padding.bottom = Some(px(0.).into());
        div().size_full().bg(c::bg()).child(
            MessageScroller::new("transcript", self.scroller.clone(), move |ix, _, _| {
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px_6()
                    .when(ix + 1 == entries.len(), |d| d.pb_4())
                    .child(div().w_full().max_w(px(CONTENT_WIDTH)).child(render_entry(
                        ix,
                        &entries[ix],
                        &md_style,
                        entity.clone(),
                    )))
            })
            .with_row_style(rows)
            .with_bottom_fade(c::bg()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::extract_tool_target;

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
}
