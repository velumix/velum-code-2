//! Experimental native glass material for GPUI dashboards.
//!
//! Rethought after the `wgpu`-shader-stage experiment failed: a child `HWND`
//! can never sample the GPUI pixels behind it, so shader "glass" only ever
//! refracted a fake procedural backdrop. Real glass here is layered GPUI
//! material composited over the *actual* UI underneath:
//!
//! - a vertical [`linear_gradient`] fill (lighter top → deeper bottom) at
//!   ~80% opacity, so live content genuinely shows through,
//! - a 1px top highlight (light catching the upper edge),
//! - a softened border and a large soft shadow for lift.
//!
//! [`GlassPanel`] is the floating card, [`GlassBadge`] the status pill, and
//! [`glass_fill`]/[`glass_border`]/[`glass_highlight`] let existing surfaces
//! (toasts, popovers) adopt the same material. Showcase: title-bar `Glass`
//! chip (`Workspace::glass_demo_open`).
//!
//! Usage:
//! ```ignore
//! GlassPanel::new("forge-health", "Forge Health")
//!     .badge(GlassBadge::new("LIVE").tone(GlassTone::Live).dot())
//!     .child(div().child("51 assets · QA 100%"))
//! ```

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{h_flex, v_flex, Sizable as _, StyledExt as _};
use gpui_kit_assets::IconName as KitIcon;

use crate::palette as c;
use crate::ui::UiStyled as _;
use crate::Workspace;

/// Returns `color` at the given opacity (0.0–1.0, clamped).
pub fn translucent(mut color: Hsla, alpha: f32) -> Hsla {
    color.a = alpha.clamp(0.0, 1.0);
    color
}

fn snow(alpha: f32) -> Hsla {
    translucent(rgb(0xffffff).into(), alpha)
}

/// The glass fill: a vertical gradient, lighter at the top where light
/// catches, deeper at the bottom, translucent enough that the real UI
/// underneath stays visible (that visibility *is* the glass effect).
pub fn glass_fill() -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(translucent(c::elevated(), 0.88), 0.0),
        linear_color_stop(translucent(c::surface(), 0.76), 1.0),
    )
}

/// The glass edge color: the theme's strong border, softened.
pub fn glass_border() -> Hsla {
    translucent(c::border_strong(), 0.55)
}

/// A 1px highlight line for the top edge of a glass surface. Place it as the
/// first child of a `relative, overflow_hidden` glass container.
pub fn glass_highlight() -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left(px(14.))
        .right(px(14.))
        .h(px(1.))
        .bg(linear_gradient(
            90.0,
            linear_color_stop(snow(0.0), 0.0),
            linear_color_stop(snow(if c::is_dark() { 0.22 } else { 0.5 }), 1.0),
        ))
        .into_any_element()
}

/// A small glass pill container (status chips in pane headers): gradient
/// fill, softened border, top highlight. Add content as children.
pub fn glass_pill() -> Div {
    h_flex()
        .relative()
        .overflow_hidden()
        .gap_1()
        .items_center()
        .px_2()
        .py_0p5()
        .rounded_full()
        .border_1()
        .border_color(glass_border())
        .bg(glass_fill())
        .child(glass_highlight())
}

/// Semantic tones shared by glass badges and panel accents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassTone {
    Neutral,
    Accent,
    Success,
    Warn,
    Error,
    Live,
    Forge,
}

impl GlassTone {
    pub fn color(self) -> Hsla {
        match self {
            Self::Neutral => c::text_muted(),
            Self::Accent => c::accent(),
            Self::Success => c::green(),
            Self::Warn => c::yellow(),
            Self::Error => c::red(),
            Self::Live => c::accent(),
            Self::Forge => c::purple(),
        }
    }

    /// Translucent pill fill for this tone.
    pub fn fill(self) -> Hsla {
        translucent(self.color(), 0.14)
    }

    /// Translucent pill border for this tone.
    pub fn stroke(self) -> Hsla {
        translucent(self.color(), 0.45)
    }
}

/// A small frosted status pill: tone-tinted fill/border, optional status dot.
#[derive(IntoElement)]
pub struct GlassBadge {
    label: SharedString,
    tone: GlassTone,
    dot: bool,
}

impl GlassBadge {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            tone: GlassTone::Neutral,
            dot: false,
        }
    }

    pub fn tone(mut self, tone: GlassTone) -> Self {
        self.tone = tone;
        self
    }

    /// Shows a leading status dot in the tone color.
    pub fn dot(mut self) -> Self {
        self.dot = true;
        self
    }
}

impl RenderOnce for GlassBadge {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let tone = self.tone;
        h_flex()
            .px_2()
            .py_0p5()
            .gap_1()
            .items_center()
            .rounded_full()
            .bg(tone.fill())
            .border_1()
            .border_color(tone.stroke())
            .when(self.dot, |row| {
                row.child(div().w(px(6.)).h(px(6.)).rounded_full().bg(tone.color()))
            })
            .child(
                div()
                    .text_caption()
                    .font_semibold()
                    .text_color(tone.color())
                    .child(self.label),
            )
    }
}

/// Frosted-glass floating panel in the native glass material: gradient fill,
/// top highlight, softened border, large shadow, header with badges.
#[derive(IntoElement)]
pub struct GlassPanel {
    id: SharedString,
    title: SharedString,
    subtitle: Option<SharedString>,
    badges: Vec<GlassBadge>,
    children: Vec<AnyElement>,
    width: f32,
}

impl GlassPanel {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            badges: Vec::new(),
            children: Vec::new(),
            width: 380.,
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn badge(mut self, badge: GlassBadge) -> Self {
        self.badges.push(badge);
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl RenderOnce for GlassPanel {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mut header = h_flex().gap_2().items_center().child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_body()
                        .font_semibold()
                        .text_color(c::text())
                        .truncate()
                        .child(self.title),
                )
                .when_some(self.subtitle, |col, sub| {
                    col.child(div().text_caption().text_color(c::text_subtle()).child(sub))
                }),
        );
        for badge in self.badges {
            header = header.child(badge);
        }

        let mut card = v_flex()
            .id(self.id)
            .relative()
            .overflow_hidden()
            .w(px(self.width))
            .max_h(px(560.))
            .radius_surface()
            .border_1()
            .border_color(glass_border())
            .bg(glass_fill())
            .shadow_lg()
            .occlude()
            .p_3()
            .gap_2()
            .child(glass_highlight())
            .child(header);
        for child in self.children {
            card = card.child(child);
        }
        card
    }
}

impl Workspace {
    /// Experimental glass-material showcase overlay (title-bar `Glass` chip).
    /// Deliberately floats over the agent dock: the translucency is real —
    /// the live UI underneath shows through the gradient fill.
    pub(crate) fn glass_demo_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.glass_demo_open {
            return div().into_any_element();
        }
        let tones: [(&str, GlassTone); 6] = [
            ("NEUTRAL", GlassTone::Neutral),
            ("ACCENT", GlassTone::Accent),
            ("SUCCESS", GlassTone::Success),
            ("WARN", GlassTone::Warn),
            ("ERROR", GlassTone::Error),
            ("FORGE", GlassTone::Forge),
        ];
        let mut tone_row = h_flex().flex_wrap().gap_1();
        for (label, tone) in tones {
            tone_row = tone_row.child(GlassBadge::new(label).tone(tone).dot());
        }

        // A miniature glass toast, previewing the material on a real surface.
        let mini_toast = h_flex()
            .relative()
            .overflow_hidden()
            .gap_2()
            .items_center()
            .px_3()
            .py_2()
            .radius_surface()
            .border_1()
            .border_color(glass_border())
            .bg(glass_fill())
            .shadow_lg()
            .child(glass_highlight())
            .child(
                div()
                    .w(px(6.))
                    .h(px(6.))
                    .rounded_full()
                    .bg(GlassTone::Success.color()),
            )
            .child(
                div()
                    .text_meta()
                    .text_color(c::text())
                    .child("Toast preview — Bake finished in 42s"),
            );

        let panel = GlassPanel::new("glass-demo", "Glass Material — Experimental")
            .width(400.)
            .subtitle("Native GPUI glass over live UI")
            .badge(GlassBadge::new("LIVE").tone(GlassTone::Live).dot())
            .badge(GlassBadge::new("v0.2").tone(GlassTone::Forge))
            .child(tone_row)
            .child(mini_toast)
            .child(div().text_meta().text_color(c::text_subtle()).child(
                "No GPU stage, no fake backdrop: a gradient fill (88% → 76%) \
                     composited over the real agent dock behind this panel, a 1px \
                     top highlight, softened border, large shadow. Toasts already \
                     use this material.",
            ))
            .child(
                h_flex()
                    .gap_1()
                    .child(GlassBadge::new("51 assets").tone(GlassTone::Accent))
                    .child(GlassBadge::new("QA 100%").tone(GlassTone::Success).dot())
                    .child(GlassBadge::new("9.5/10").tone(GlassTone::Warn)),
            )
            .child(
                Button::new("glass-demo-close")
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::X)
                    .label("Close demo")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.glass_demo_open = false;
                        cx.notify();
                    })),
            );

        div()
            .absolute()
            .inset_0()
            .pt(px(52.))
            .pr(px(20.))
            .flex()
            .items_start()
            .justify_end()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.glass_demo_open = false;
                    this.close_all_overlays(window, cx);
                }),
            )
            .child(panel)
            .into_any_element()
    }
}
