//! Desktop-mirror HUD component kit for VelumCode Mobile (pure GPUI 0.3.12).
//!
//! Mirrors Desktop `app/src/hud.rs` using pure GPUI primitives:
//! luminous top-rail cards, micro-chamfered live/static badges (0% idle GPU),
//! discrete segmented HUD energy gauges, calm section kickers, and tactile pills.
use crate::motion;
use crate::theme as c;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Div, ElementId, FontWeight, Hsla, SharedString, Stateful};

#[cfg(target_os = "android")]
pub const MONO: &str = "Droid Sans Mono";
#[cfg(not(target_os = "android"))]
pub const MONO: &str = "monospace";

/// Sleek themed chamfered card with a flush 2px luminous top accent rail and
/// crisp surface elevation. Chain `.child(...)` onto the returned `Div`.
pub fn hud_card(accent: Hsla, active: bool) -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .rounded(px(12.))
        .bg(if active { c::elevated() } else { c::surface() })
        .border_1()
        .border_color(if active {
            accent.opacity(0.75)
        } else {
            c::border()
        })
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .h(px(2.))
                .flex_none()
                .bg(if active { accent } else { accent.opacity(0.45) }),
        )
}

/// Micro-chamfered telemetry status badge (`ONLINE`, `RUNNING`, `CONVOY`, etc.).
/// Uses a 30 FPS synced `pulse_dot` ONLY when `live == true`, and a zero-GPU
/// static `dot` when idle.
pub fn hud_badge(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    accent: Hsla,
    live: bool,
) -> AnyElement {
    let label: SharedString = label.into();
    let indicator = if live {
        motion::pulse_dot(id, accent)
    } else {
        motion::dot(accent)
    };

    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(8.))
        .py(px(3.))
        .flex_none()
        .rounded(px(6.))
        .border_1()
        .border_color(accent.opacity(if live { 0.7 } else { 0.45 }))
        .bg(accent.opacity(if c::is_dark() { 0.14 } else { 0.10 }))
        .child(indicator)
        .child(
            div()
                .font_family(MONO)
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if c::is_dark() { c::text() } else { accent })
                .child(label),
        )
        .into_any_element()
}

/// Segmented discrete progress track matching Desktop's HUD gauges.
/// `ratio` is clamped to `0.0..=1.0`, `segments` is clamped to `4..=24`.
pub fn hud_gauge(ratio: f32, segments: usize, accent: Hsla, height: f32) -> AnyElement {
    let count = segments.clamp(4, 24);
    let clamped = ratio.clamp(0.0, 1.0);
    let lit = ((clamped * count as f32).round() as usize).min(count);
    let h = height.max(4.0);

    let mut track = div()
        .w_full()
        .p(px(2.))
        .rounded(px(5.))
        .bg(c::editor_dark())
        .border_1()
        .border_color(c::border())
        .flex()
        .items_center()
        .gap(px(3.));

    for idx in 0..count {
        let is_lit = idx < lit;
        let cell_bg = if is_lit {
            if idx + 1 == lit {
                accent
            } else {
                accent.opacity(0.84)
            }
        } else {
            c::element()
        };
        track = track.child(
            div()
                .flex_1()
                .h(px(h))
                .rounded(px(2.))
                .bg(cell_bg),
        );
    }

    track.into_any_element()
}

/// Calm uppercase monospace/semibold section kicker with an optional right stat.
pub fn section_header(title: impl Into<SharedString>, right_note: Option<String>) -> AnyElement {
    let title: SharedString = title.into();
    div()
        .w_full()
        .px(px(2.))
        .pt(px(2.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .font_family(MONO)
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .text_color(c::text_subtle())
                .child(title),
        )
        .when_some(right_note, |row, note| {
            row.child(
                div()
                    .font_family(MONO)
                    .text_size(px(11.))
                    .text_color(c::text_muted())
                    .child(note),
            )
        })
        .into_any_element()
}

/// Tactile pill CTA button with automatic WCAG contrast foreground on `primary`.
/// Attach `.on_click(cx.listener(...))` directly to the returned `Stateful<Div>`.
pub fn pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    accent: Hsla,
    primary: bool,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .px(px(12.))
        .py(px(8.))
        .rounded(px(9.))
        .flex()
        .items_center()
        .justify_center()
        .bg(if primary {
            accent
        } else {
            accent.opacity(if c::is_dark() { 0.14 } else { 0.10 })
        })
        .border_1()
        .border_color(if primary { accent } else { accent.opacity(0.55) })
        .text_size(px(12.))
        .font_weight(if primary {
            FontWeight::BOLD
        } else {
            FontWeight::SEMIBOLD
        })
        .text_color(if primary {
            c::contrast_fg(accent)
        } else if c::is_dark() {
            c::text()
        } else {
            accent
        })
        .child(label)
}

/// Compact segmented sub-tab button for 3-way tab bars (`Queue | Convoy | Mail`, etc.).
pub fn segment_pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex_1()
        .py(px(7.))
        .px(px(8.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .bg(if active { c::accent() } else { c::editor_dark() })
        .border_1()
        .border_color(if active { c::accent() } else { c::border() })
        .text_size(px(12.))
        .font_weight(if active {
            FontWeight::BOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if active {
            c::contrast_fg(c::accent())
        } else {
            c::text_muted()
        })
        .child(label)
}

/// Compact telemetry KPI stat tile with a left luminous accent spine.
pub fn stat_tile(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    accent: Hsla,
) -> Div {
    let label: SharedString = label.into();
    let value: SharedString = value.into();
    div()
        .flex_1()
        .min_w_0()
        .px(px(10.))
        .py(px(9.))
        .rounded(px(9.))
        .bg(c::surface())
        .border_1()
        .border_color(c::border())
        .border_l_2()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .font_family(MONO)
                .text_size(px(10.))
                .text_color(c::text_subtle())
                .truncate()
                .child(label),
        )
        .child(
            div()
                .font_family(MONO)
                .text_size(px(16.))
                .font_weight(FontWeight::BOLD)
                .text_color(accent)
                .truncate()
                .child(value),
        )
}

/// Calm empty-state card used when a list or telemetry pane has no entries yet.
pub fn empty_card(
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
) -> Div {
    let title: SharedString = title.into();
    let subtitle: SharedString = subtitle.into();
    div()
        .w_full()
        .flex_shrink_0()
        .p(px(16.))
        .rounded(px(12.))
        .bg(c::surface())
        .border_1()
        .border_color(c::border())
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c::text())
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(c::text_muted())
                .child(subtitle),
        )
}

/// Pure-GPUI 3-slider settings icon (avoids missing Unicode glyphs on Android).
pub fn icon_settings(color: Hsla) -> Div {
    let row = |dot_left: f32| {
        div()
            .w(px(14.))
            .h(px(4.))
            .flex()
            .items_center()
            .relative()
            .child(div().w_full().h(px(1.5)).rounded_full().bg(color.opacity(0.75)))
            .child(
                div()
                    .absolute()
                    .left(px(dot_left))
                    .size(px(4.))
                    .rounded_full()
                    .bg(color),
            )
    };
    div()
        .size(px(16.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .child(row(2.5))
        .child(row(8.5))
        .child(row(4.5))
}

/// Pure-GPUI 2x2 Beads node-grid icon (replaces non-Roboto diamond glyph).
pub fn icon_beads(color: Hsla) -> Div {
    let dot = || div().size(px(4.5)).rounded(px(1.5)).bg(color);
    div()
        .size(px(14.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .child(div().flex().gap(px(2.)).child(dot()).child(dot()))
        .child(div().flex().gap(px(2.)).child(dot()).child(dot()))
}

/// Pure-GPUI compact `</>` monospace code icon.
pub fn icon_code(color: Hsla) -> Div {
    div()
        .h(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .font_family(MONO)
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(color)
        .child("</>")
}

/// Pure-GPUI git branch glyph (dot + fork line, zero font dependency).
pub fn icon_branch(color: Hsla) -> Div {
    div()
        .w(px(12.))
        .h(px(14.))
        .relative()
        .flex_none()
        .child(
            div()
                .absolute()
                .left(px(1.))
                .top(px(1.))
                .size(px(4.))
                .rounded_full()
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .left(px(2.5))
                .top(px(4.))
                .w(px(1.5))
                .h(px(7.))
                .bg(color.opacity(0.8)),
        )
        .child(
            div()
                .absolute()
                .left(px(1.))
                .top(px(10.))
                .size(px(4.))
                .rounded_full()
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .left(px(7.))
                .top(px(3.))
                .size(px(4.))
                .rounded_full()
                .bg(color.opacity(0.9)),
        )
        .child(
            div()
                .absolute()
                .left(px(3.5))
                .top(px(6.5))
                .w(px(5.))
                .h(px(1.5))
                .bg(color.opacity(0.75)),
        )
}

/// Crisp Android-safe chevron indicator (`v` / `^` / `>`).
pub fn icon_chevron(open: bool, color: Hsla) -> Div {
    div()
        .font_family(MONO)
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(color)
        .child(if open { "^" } else { "v" })
}

/// Crisp inline caret bar for focused Android text fields.
pub fn caret_bar() -> Div {
    div()
        .w(px(2.))
        .h(px(14.))
        .rounded(px(1.))
        .bg(c::accent())
        .flex_none()
}
