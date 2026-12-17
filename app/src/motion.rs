//! Shared motion & tween engine: analytical spring physics, cubic/exponential
//! easing curves, staggered bento entrances, sheet/drawer glides, and live
//! GPU shader sweep timings so every view moves with the same calm precision.
//!
//! All one-shot entrance tweens run at native display refresh rate and stop
//! cleanly at `t = 1.0` (zero idle wakeups under demand-driven vsync). Looping
//! activity indicators stay capped at 30 fps.
use std::time::Duration;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{shimmer::ShimmerText, skeleton::Skeleton};

use crate::palette as c;
use crate::ui::UiStyled as _;

const LOOP_FPS: f32 = 30.;
const SWEEP: Duration = Duration::from_millis(1300);

/// Standard motion duration tokens across the shell.
#[allow(dead_code)]
pub const INSTANT: Duration = Duration::from_millis(120);
pub const FAST: Duration = Duration::from_millis(180);
pub const NORMAL: Duration = Duration::from_millis(240);
pub const GAUGE_SWEEP: Duration = Duration::from_millis(480);
pub const HERO_SWEEP: Duration = Duration::from_millis(620);

/// Clamp `t` into `[0.0, 1.0]`.
#[inline]
pub fn clamp01(t: f32) -> f32 {
    t.clamp(0.0, 1.0)
}

/// Linear interpolation between `a` and `b`.
#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Crisp iOS/Linear-style exponential ease-out: fast tactile launch, silky rest.
#[inline]
pub fn ease_out_expo(t: f32) -> f32 {
    let t = clamp01(t);
    if t >= 1.0 {
        1.0
    } else if t <= 0.0 {
        0.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * t)
    }
}

/// Smooth cubic ease-out for quiet crossfades and micro-transitions.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - clamp01(t);
    1.0 - inv * inv * inv
}

/// Refined subtle overshoot curve (`c1 = 1.15`) for floating sheets and toasts.
#[inline]
#[allow(dead_code)]
pub fn ease_out_back(t: f32) -> f32 {
    let t = clamp01(t);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let c1 = 1.15;
    let c3 = c1 + 1.0;
    let u = t - 1.0;
    1.0 + c3 * u * u * u + c1 * u * u
}

/// Analytical damped harmonic spring curve normalized so `f(0) == 0` and
/// `f(1) == 1`. Values around `(damping_ratio = 0.82, angular_freq = 11.5)`
/// give a tight, tactile settle with ~1% micro-overshoot.
pub fn spring_settle(damping_ratio: f32, angular_freq: f32) -> impl Fn(f32) -> f32 + 'static {
    let zeta = damping_ratio.clamp(0.35, 0.99);
    let omega = angular_freq.max(2.0);
    let omega_d = omega * (1.0 - zeta * zeta).sqrt();
    let k = zeta / (1.0 - zeta * zeta).sqrt();

    let eval_raw = move |t: f32| -> f32 {
        let decay = (-zeta * omega * t).exp();
        1.0 - decay * ((omega_d * t).cos() + k * (omega_d * t).sin())
    };
    let end = eval_raw(1.0).max(0.001);

    move |t: f32| {
        let t = clamp01(t);
        if t <= 0.0 {
            0.0
        } else if t >= 1.0 {
            1.0
        } else {
            eval_raw(t) / end
        }
    }
}

/// Delays an inner easing curve until `delay_frac` of the duration has elapsed,
/// remapping `[delay_frac, 1.0]` smoothly into `[0.0, 1.0]`.
pub fn staggered_curve(
    delay_frac: f32,
    inner: impl Fn(f32) -> f32 + 'static,
) -> impl Fn(f32) -> f32 + 'static {
    let d = delay_frac.clamp(0.0, 0.85);
    move |t: f32| {
        let t = clamp01(t);
        if t <= d {
            0.0
        } else if t >= 1.0 {
            1.0
        } else {
            inner((t - d) / (1.0 - d))
        }
    }
}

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

/// gpui-kit's `ShimmerText` in the shell's colours: the label to show while
/// work is in progress (thinking, a running tool, a turn with nothing new
/// to show yet). The component honours reduced-motion on its own.
pub fn shimmer_label(text: impl Into<SharedString>, color: Hsla) -> ShimmerText {
    ShimmerText::new(text)
        .text_color(color)
        .flex_none()
        .truncate()
}

/// Placeholder rows while a list loads, built from gpui-kit's `Skeleton`
/// (which pulses itself). Widths vary so the block reads as content rather
/// than as a grid.
pub fn skeleton_rows(_id: &'static str, rows: usize) -> impl IntoElement {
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
                .child(Skeleton::new().size(px(14.)).flex_none().rounded(px(4.)))
                .child(
                    Skeleton::new()
                        .secondary()
                        .h(px(10.))
                        .w(relative(WIDTHS[ix % WIDTHS.len()]))
                        .rounded_full(),
                )
        }))
}

fn v_stack() -> Div {
    div().flex().flex_col()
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
        Animation::new(NORMAL).with_easing(ease_out_expo),
        |el, t| el.opacity(clamp01(t)).mt(px((1. - t) * 6.)),
    )
}

/// Staggered bento card / section entrance: each `index` trails by `step_ms`
/// and glides up `lift_px -> 0` with `ease_out_expo`.
pub fn appear_stagger<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    index: usize,
    step_ms: u64,
    lift_px: f32,
    element: E,
) -> AnimationElement<E> {
    let delay_ms = (index as u64).saturating_mul(step_ms).min(240);
    let base_ms = 260u64;
    let total_ms = base_ms + delay_ms;
    let delay_frac = delay_ms as f32 / total_ms as f32;
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(total_ms))
            .with_easing(staggered_curve(delay_frac, ease_out_expo)),
        move |el, t| el.opacity(clamp01(t)).mt(px((1. - t) * lift_px)),
    )
}

/// Tactile spring-settled staggered entrance for hero & bento cards: trails by
/// `step_ms` and settles with damped harmonic spring physics, stopping cleanly
/// at `t = 1.0` (0% idle GPU).
pub fn spring_stagger<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    index: usize,
    step_ms: u64,
    lift_px: f32,
    element: E,
) -> AnimationElement<E> {
    let delay_ms = (index as u64).saturating_mul(step_ms).min(280);
    let base_ms = 320u64;
    let total_ms = base_ms + delay_ms;
    let delay_frac = delay_ms as f32 / total_ms as f32;
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(total_ms))
            .with_easing(staggered_curve(delay_frac, spring_settle(0.84, 11.2))),
        move |el, t| {
            let alpha = clamp01(t * 1.18);
            el.opacity(alpha).mt(px(lerp(lift_px, 0.0, t)))
        },
    )
}

/// Floating glass modal / Command Palette entrance: crisp spring drop + fade.
pub fn sheet_enter<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(240)).with_easing(spring_settle(0.84, 11.5)),
        |el, t| {
            let alpha = clamp01(t * 1.15);
            el.opacity(alpha).mt(px(lerp(-10.0, 0.0, t)))
        },
    )
}

/// Soft scrim fade-in for floating modal backdrops.
pub fn backdrop_fade<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(140)).with_easing(ease_out_cubic),
        |el, t| el.opacity(clamp01(t)),
    )
}

/// Bottom-anchored drawer & composer popover rise (`+10px -> 0` + fade).
pub fn drawer_rise<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(FAST).with_easing(ease_out_expo),
        |el, t| el.opacity(clamp01(t)).mb(px(lerp(-8.0, 0.0, t))),
    )
}

/// Top-anchored dropdown menu glide (`-8px -> 0` + fade).
pub fn dropdown_drop<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(FAST).with_easing(ease_out_expo),
        |el, t| el.opacity(clamp01(t)).mt(px(lerp(-8.0, 0.0, t))),
    )
}

/// Right-edge spring slide-in for toasts & live notifications.
pub fn toast_slide<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(NORMAL).with_easing(spring_settle(0.82, 11.0)),
        |el, t| el.opacity(clamp01(t * 1.2)).mr(px(lerp(-18.0, 0.0, t))),
    )
}

/// Subtle, zero-layout-shift view crossfade when switching center views.
pub fn view_enter<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(FAST).with_easing(ease_out_cubic),
        |el, t| el.opacity(lerp(0.15, 1.0, clamp01(t))),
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
        Animation::new(NORMAL).with_easing(ease_out_cubic),
        |el, t| el.opacity(clamp01(t)),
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

#[cfg(test)]
mod tests {
    use super::{
        clamp01, ease_out_back, ease_out_cubic, ease_out_expo, lerp, spring_settle, staggered_curve,
    };

    #[test]
    fn easing_curves_hit_exact_endpoints() {
        for curve in [ease_out_expo, ease_out_cubic, ease_out_back] {
            assert_eq!(curve(0.0), 0.0);
            assert_eq!(curve(1.0), 1.0);
            assert!(curve(0.5) > 0.5, "ease-out should exceed linear midpoint");
        }
        assert_eq!(clamp01(-0.5), 0.0);
        assert_eq!(clamp01(1.8), 1.0);
        assert!((lerp(10.0, 20.0, 0.25) - 12.5).abs() < 1e-5);
    }

    #[test]
    fn spring_settle_normalizes_endpoints_and_progresses() {
        let spring = spring_settle(0.82, 11.5);
        assert_eq!(spring(0.0), 0.0);
        assert_eq!(spring(1.0), 1.0);
        assert!(spring(0.25) > 0.45);
        assert!(spring(0.5) > 0.85);
        assert!(spring(0.75) < 1.06);
    }

    #[test]
    fn staggered_curve_waits_for_delay_then_completes() {
        let curve = staggered_curve(0.4, ease_out_expo);
        assert_eq!(curve(0.0), 0.0);
        assert_eq!(curve(0.2), 0.0);
        assert_eq!(curve(0.4), 0.0);
        assert!(curve(0.7) > 0.7);
        assert_eq!(curve(1.0), 1.0);
    }
}
