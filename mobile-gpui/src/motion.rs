//! Native GPUI motion & tween engine for VelumCode Mobile.
//!
//! Pure `gpui` primitives only (zero `gpui-component` dependency). All one-shot
//! entrance tweens stop cleanly at `t = 1.0` (0% idle GPU), while looping live
//! activity indicators are phase-synced and capped at 30 FPS.
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, ease_in_out, pulsating_between, px, relative, Animation, AnimationElement,
    AnimationExt as _, AnyElement, ElementId, Hsla, IntoElement, ParentElement as _, Styled,
};
use std::time::Duration;

const LOOP_FPS: f32 = 30.0;
const SWEEP: Duration = Duration::from_millis(1300);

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

/// Crisp exponential ease-out: fast tactile launch, silky rest.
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

/// Analytical damped harmonic spring normalized so `f(0) == 0` and `f(1) == 1`.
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

/// Staggered card entrance: trails by `step_ms` and glides up `lift_px -> 0`
/// with `ease_out_expo`, stopping cleanly at `t = 1.0`.
pub fn appear_stagger<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    index: usize,
    step_ms: u64,
    lift_px: f32,
    element: E,
) -> AnimationElement<E> {
    let delay_ms = (index as u64).saturating_mul(step_ms).min(240);
    let base_ms = 240u64;
    let total_ms = base_ms + delay_ms;
    let delay_frac = delay_ms as f32 / total_ms as f32;
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(total_ms))
            .with_easing(staggered_curve(delay_frac, ease_out_expo)),
        move |el, t| el.opacity(clamp01(t)).mt(px((1.0 - t) * lift_px)),
    )
}

/// Tactile spring-settled staggered entrance for hero & bento cards.
pub fn spring_stagger<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    index: usize,
    step_ms: u64,
    lift_px: f32,
    element: E,
) -> AnimationElement<E> {
    let delay_ms = (index as u64).saturating_mul(step_ms).min(260);
    let base_ms = 300u64;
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

/// Static status indicator dot (0% idle GPU).
pub fn dot(color: Hsla) -> AnyElement {
    div()
        .size(px(6.))
        .rounded_full()
        .flex_none()
        .bg(color)
        .into_any_element()
}

/// Live 30 FPS synced pulsing status dot — use ONLY when work is actively live!
pub fn pulse_dot(id: impl Into<ElementId>, color: Hsla) -> AnyElement {
    div()
        .size(px(6.))
        .rounded_full()
        .flex_none()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(1600))
                .repeat_synced()
                .with_easing(pulsating_between(0.32, 1.0))
                .with_max_fps(LOOP_FPS),
            move |el, t| el.bg(color.opacity(t)),
        )
        .into_any_element()
}

/// Thin 2px track with a luminous bar sweeping across it (30 FPS synced).
pub fn sweep_line(id: impl Into<ElementId>, color: Hsla) -> AnyElement {
    div()
        .relative()
        .w_full()
        .h(px(2.))
        .flex_none()
        .overflow_hidden()
        .bg(color.opacity(0.14))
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
                    |bar, t| bar.left(relative(-0.32 + t * 1.32)),
                ),
        )
        .into_any_element()
}

/// `sweep_line` when `busy`, or an empty 2px spacer when idle (0% idle GPU,
/// zero layout shift when work starts or stops).
pub fn busy_line(id: impl Into<ElementId>, busy: bool, color: Hsla) -> AnyElement {
    div()
        .w_full()
        .h(px(2.))
        .flex_none()
        .when(busy, |d| d.child(sweep_line(id, color)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_curves_hit_exact_endpoints_and_clamp() {
        for curve in [ease_out_expo, ease_out_cubic] {
            assert_eq!(curve(0.0), 0.0);
            assert_eq!(curve(1.0), 1.0);
            assert_eq!(curve(-0.2), 0.0);
            assert_eq!(curve(1.4), 1.0);
            assert!(curve(0.5) > 0.5, "ease-out should exceed linear midpoint");
        }
        assert_eq!(clamp01(-0.5), 0.0);
        assert_eq!(clamp01(2.0), 1.0);
        assert!((lerp(10.0, 20.0, 0.25) - 12.5).abs() < 1e-5);
    }

    #[test]
    fn spring_settle_normalizes_endpoints_and_settles() {
        let spring = spring_settle(0.84, 11.2);
        assert_eq!(spring(0.0), 0.0);
        assert_eq!(spring(1.0), 1.0);
        assert!(spring(0.25) > 0.40);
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
