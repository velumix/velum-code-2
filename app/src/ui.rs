//! Shared sizes: the type scale, row heights and corner radii every view uses.
//!
//! Views pick a size by its job (`text_label`, `row`, `radius_surface`, …)
//! rather than a raw number, so the whole shell stays on one scale and a
//! change here changes it everywhere. Text sizes are in rems (16px by
//! default), so a future UI zoom (`Window::set_rem_size`) scales them too.
//!
//! | Job | Size |
//! |---|---|
//! | `text_body` — composer, messages, dialog body | 14px |
//! | `text_label` — list rows, tabs, menu items, buttons | 13px |
//! | `text_meta` — paths, counts, timestamps, hints, status bar | 12px |
//! | `text_caption` — section headers, badges | 11px |
//! | `row_compact` — status bar items, chips, tree rows | 22px |
//! | `row` — list items, menu items, toolbar controls | 28px |
//! | `row_tall` — tab bars, panel headers, toolbars | 34px |
//! | `radius_control` — rows, chips, buttons, inputs | 6px |
//! | `radius_surface` — cards, popovers, modals, composer | 8px |
use gpui::{px, rems, Pixels, Styled};

pub const ROW_COMPACT: Pixels = px(22.);
pub const ROW: Pixels = px(28.);
pub const ROW_TALL: Pixels = px(34.);
pub const RADIUS_CONTROL: Pixels = px(8.);
pub const RADIUS_SURFACE: Pixels = px(12.);

pub trait UiStyled: Styled + Sized {
    fn text_body(self) -> Self {
        self.text_size(rems(0.875))
    }
    fn text_label(self) -> Self {
        self.text_size(rems(0.8125))
    }
    fn text_meta(self) -> Self {
        self.text_size(rems(0.75))
    }
    fn text_caption(self) -> Self {
        self.text_size(rems(0.6875))
    }
    fn row_compact(self) -> Self {
        self.h(ROW_COMPACT)
    }
    fn row(self) -> Self {
        self.h(ROW)
    }
    fn row_tall(self) -> Self {
        self.h(ROW_TALL)
    }
    fn radius_control(self) -> Self {
        self.rounded(RADIUS_CONTROL)
    }
    fn radius_surface(self) -> Self {
        self.rounded(RADIUS_SURFACE)
    }
}

impl<T: Styled> UiStyled for T {}
