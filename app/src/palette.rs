//! Zed One Dark colors. Chrome uses these directly so the shell matches Zed
//! regardless of component-library defaults.
use gpui::{rgb, Hsla};

pub fn bg() -> Hsla {
    rgb(0x282c33).into()
}
pub fn surface() -> Hsla {
    rgb(0x2f343e).into()
}
pub fn editor_dark() -> Hsla {
    rgb(0x23272e).into()
}
pub fn element() -> Hsla {
    rgb(0x3b414d).into()
}
pub fn element_hover() -> Hsla {
    rgb(0x363c46).into()
}
pub fn element_selected() -> Hsla {
    rgb(0x454a56).into()
}
pub fn border() -> Hsla {
    rgb(0x363c46).into()
}
pub fn border_strong() -> Hsla {
    rgb(0x464b57).into()
}
pub fn text() -> Hsla {
    rgb(0xdce0e5).into()
}
pub fn text_muted() -> Hsla {
    rgb(0xa9afbc).into()
}
pub fn text_placeholder() -> Hsla {
    rgb(0x878a98).into()
}
pub fn accent() -> Hsla {
    rgb(0x74ade8).into()
}
pub fn green() -> Hsla {
    rgb(0xa1c181).into()
}
pub fn purple() -> Hsla {
    rgb(0xb477cf).into()
}
pub fn red() -> Hsla {
    rgb(0xd07277).into()
}
pub fn yellow() -> Hsla {
    rgb(0xdec184).into()
}
