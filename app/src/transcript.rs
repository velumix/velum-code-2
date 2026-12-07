//! The thread transcript as its own entity, so the workspace can embed it as a
//! cached view: composer caret blinks and chrome hovers then repaint without
//! re-rendering every visible markdown row.
use std::rc::Rc;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::message_scroller::{MessageScroller, MessageScrollerState};

use crate::{markdown_style, palette as c, render_entry, sample::Entry, CONTENT_WIDTH};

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
}

impl Render for Transcript {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let md_style = Rc::new(markdown_style(cx));
        let entries = self.entries.clone();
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
                    .child(
                        div()
                            .w_full()
                            .max_w(px(CONTENT_WIDTH))
                            .child(render_entry(ix, &entries[ix], &md_style)),
                    )
            })
            .with_row_style(rows)
            .with_bottom_fade(c::bg()),
        )
    }
}
