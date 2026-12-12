//! Shared motion: the few animations the shell uses to show that something is
//! happening, so every view moves the same way.
//!
//! | Helper | Use it for |
//! |---|---|
//! | `sweep_line` | work with no known end: a turn, a registry search, a git refresh |
//! | `skeleton_rows` | a list whose rows are still loading |
//! | `working_dots` | the agent is working but has nothing new to show yet |
//! | `breathe` | a border or tint that should read as "live" |
//! | `appear` | a new row, card or toast arriving |
//!
//! Looping animations are capped at 30 fps: they only signal activity, and a
//! repaint per display frame would cost CPU for no visible gain.
use std::time::Duration;

use gpui::{prelude::FluentBuilder as _, *};

use crate::palette as c;
use crate::ui::UiStyled as _;

const LOOP_FPS: f32 = 30.;
const SWEEP: Duration = Duration::from_millis(1300);
const PULSE: Duration = Duration::from_millis(1400);
const APPEAR: Duration = Duration::from_millis(220);

/// A thin track with a segment sliding across it: work with no known end.
pub fn sweep_line(id: impl Into<ElementId>, color: Hsla) -> impl IntoElement {
    div()
        .relative()
        .w_full()
        .h(px(2.))
        .flex_none()
        .overflow_hidden()
        .bg(color.opacity(0.12))
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(relative(0.32))
                .rounded_full()
                .bg(color)
                .with_animation(
                    id,
                    Animation::new(SWEEP)
                        .repeat_synced()
                        .with_easing(ease_in_out)
                        .with_max_fps(LOOP_FPS),
                    // From fully off the left edge to fully off the right one.
                    |bar, t| bar.left(relative(-0.32 + t * 1.32)),
                ),
        )
}

/// Placeholder rows that pulse while a list loads. Widths vary so the block
/// reads as content rather than as a grid.
pub fn skeleton_rows(id: &'static str, rows: usize) -> impl IntoElement {
    const WIDTHS: [f32; 5] = [0.72, 0.54, 0.86, 0.48, 0.64];
    v_stack()
        .w_full()
        .gap_2p5()
        .py_2()
        .children((0..rows).map(|ix| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .size(px(14.))
                        .flex_none()
                        .radius_control()
                        .bg(c::element()),
                )
                .child(
                    div()
                        .h(px(10.))
                        .w(relative(WIDTHS[ix % WIDTHS.len()]))
                        .rounded_full()
                        .bg(c::element()),
                )
        }))
        .with_animation(
            id,
            Animation::new(PULSE)
                .repeat_synced()
                .with_easing(pulsating_between(0.45, 1.))
                .with_max_fps(LOOP_FPS),
            |rows, t| rows.opacity(t),
        )
}

fn v_stack() -> Div {
    div().flex().flex_col()
}

/// Three dots rising in turn: the agent is working on something it has not
/// shown yet.
pub fn working_dots(id: impl Into<ElementId>, color: Hsla) -> impl IntoElement {
    let id = id.into();
    div()
        .flex()
        .items_end()
        .gap(px(3.))
        .h(px(10.))
        .children((0..3).map(move |ix| {
            div().size(px(5.)).rounded_full().bg(color).with_animation(
                ElementId::NamedInteger(format!("{id}-dot").into(), ix as u64),
                Animation::new(Duration::from_millis(1050))
                    .repeat_synced()
                    .with_max_fps(LOOP_FPS),
                move |d, t| {
                    // Each dot peaks a third of the cycle after the last.
                    let phase = (t - ix as f32 / 3.).rem_euclid(1.);
                    let lift = (phase * std::f32::consts::TAU).sin().max(0.);
                    d.mb(px(lift * 4.)).opacity(0.35 + lift * 0.65)
                },
            )
        }))
}

/// Pulses `color` between faint and full, for a border or tint that marks
/// something as live. `apply` puts the current color on the element.
pub fn breathe<E: IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
    color: Hsla,
    apply: impl Fn(E, Hsla) -> E + 'static,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(1800))
            .repeat_synced()
            .with_easing(pulsating_between(0.35, 1.))
            .with_max_fps(LOOP_FPS),
        move |el, t| apply(el, color.opacity(t)),
    )
}

/// Fades an element in and lifts it a few pixels as it arrives. Plays once
/// per element id.
pub fn appear<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(APPEAR).with_easing(ease_out_quint()),
        |el, t| el.opacity(t).mt(px((1. - t) * 6.)),
    )
}

/// `sweep_line` when `busy`, an empty 2px spacer otherwise, so the layout
/// does not jump when work starts or stops.
pub fn busy_line(id: impl Into<ElementId>, busy: bool, color: Hsla) -> AnyElement {
    div()
        .w_full()
        .h(px(2.))
        .flex_none()
        .when(busy, |d| d.child(sweep_line(id, color)))
        .into_any_element()
}

/// Fades an element in without moving it, for rows inside measured lists
/// (the transcript) where a shift would throw off scroll positions.
pub fn fade_in<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(APPEAR).with_easing(ease_out_quint()),
        |el, t| el.opacity(t),
    )
}

/// A loading list: what is being fetched, a sweep, then placeholder rows.
pub fn loading_rows(id: &'static str, label: &'static str, rows: usize) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap_1p5()
        .px_2()
        .py_2()
        .child(sweep_line(
            ElementId::Name(format!("{id}-sweep").into()),
            c::accent(),
        ))
        .child(div().text_meta().text_color(c::text_muted()).child(label))
        .child(skeleton_rows(id, rows))
}
