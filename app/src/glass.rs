//! Experimental frosted-glass components for dashboards (GPUI).
//!
//! Two layers:
//! - [`GlassPanel`] / [`GlassBadge`]: GPUI-native frosted cards (translucent
//!   elevated fill, softened border, large shadow) in the active Velum theme.
//! - [`glass_shader_source`]: a *proper* WGSL frosted-glass shader (fbm frost
//!   refraction over an animated backdrop, SDF rounded-rect mask, fresnel
//!   edge, specular sweep) rendered by the native `wgpu` child surface
//!   (`crate::gpu_viewport`) — real per-pixel glass, no alpha-fill shortcut.
//!   The showcase (title-bar `Glass` chip) embeds that shader stage live.
//!
//! Usage:
//! ```ignore
//! GlassPanel::new("forge-health", "Forge Health")
//!     .badge(GlassBadge::new("LIVE").tone(GlassTone::Live).dot())
//!     .child(div().child("51 assets · QA 100%"))
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{h_flex, v_flex, Sizable as _, StyledExt as _};
use gpui_kit_assets::IconName as KitIcon;

use crate::gpu_viewport::{GpuMode, GpuViewportHost};
use crate::palette as c;
use crate::ui::UiStyled as _;
use crate::Workspace;

/// Converts an `Hsla` color to linear-ish RGB floats for WGSL uniforms.
pub fn hsla_to_rgb(color: Hsla) -> [f32; 3] {
    let (h, s, l) = (color.h * 360.0, color.s, color.l);
    let chroma = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = chroma * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - chroma / 2.0;
    let (r, g, b) = match h {
        h if h < 60.0 => (chroma, x, 0.0),
        h if h < 120.0 => (x, chroma, 0.0),
        h if h < 180.0 => (0.0, chroma, x),
        h if h < 240.0 => (0.0, x, chroma),
        h if h < 300.0 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    [r + m, g + m, b + m]
}

/// WGSL frosted-glass fragment shader for the `wgpu` playground pipeline
/// (uniforms: `u.resolution`, `u.time`, `u.frame`, `u.mouse`). Renders an
/// animated aurora backdrop, refracts it through fbm frost inside an SDF
/// rounded rect, and adds a fresnel rim + moving specular sweep tinted by
/// `tone`. This is the shader the Glass showcase embeds live.
pub fn glass_shader_source(tone: GlassTone) -> String {
    let [r, g, b] = hsla_to_rgb(tone.color());
    format!(
        r#"// Velum Glass — WGSL frosted glass (experimental)
@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{
    let res = max(u.resolution, vec2<f32>(1.0, 1.0));
    let uv = pos.xy / res;
    let t = u.time;
    let tone = vec3<f32>({r:.4}, {g:.4}, {b:.4});

    // Animated aurora backdrop (what the glass refracts).
    var backdrop = vec3<f32>(0.055, 0.065, 0.09);
    let a1 = sin(uv.x * 5.0 + t * 0.45) * cos(uv.y * 4.0 - t * 0.32);
    let a2 = sin((uv.x + uv.y) * 7.0 - t * 0.55);
    let a3 = sin(length(uv - vec2<f32>(0.72, 0.28)) * 11.0 - t * 0.8);
    backdrop += vec3<f32>(0.00, 0.55, 0.75) * smoothstep(0.15, 0.95, a1 * 0.5 + 0.5) * 0.34;
    backdrop += vec3<f32>(0.42, 0.30, 0.85) * smoothstep(0.25, 1.0, a2 * 0.5 + 0.5) * 0.30;
    backdrop += vec3<f32>(0.95, 0.45, 0.25) * smoothstep(0.45, 1.0, a3 * 0.5 + 0.5) * 0.20;
    let dots = smoothstep(0.46, 0.5, fract(uv.x * 36.0) * fract(uv.y * 36.0));
    backdrop += vec3<f32>(0.5) * dots * 0.05;

    // Frost: fbm value noise bends the backdrop lookup (refraction).
    let n1 = fract(sin(dot(floor(pos.xy / 4.0), vec2<f32>(12.9898, 78.233))) * 43758.5453);
    let n2 = fract(sin(dot(floor(pos.xy / 9.0) + 19.19, vec2<f32>(26.651, 41.317))) * 24634.6345);
    let n3 = fract(sin(dot(floor(pos.xy / 21.0) + 7.77, vec2<f32>(53.731, 17.419))) * 12451.2077);
    let drift = vec2<f32>(sin(t * 0.21), cos(t * 0.17)) * 2.5;
    let frost = (vec2<f32>(n1, n2) - 0.5) * 11.0 + (vec2<f32>(n2, n3) - 0.5) * 6.0 + drift;
    let refr = (pos.xy + frost) / res;
    var glass_col = vec3<f32>(0.055, 0.065, 0.09);
    let b1 = sin(refr.x * 5.0 + t * 0.45) * cos(refr.y * 4.0 - t * 0.32);
    let b2 = sin((refr.x + refr.y) * 7.0 - t * 0.55);
    glass_col += vec3<f32>(0.00, 0.55, 0.75) * smoothstep(0.15, 0.95, b1 * 0.5 + 0.5) * 0.34;
    glass_col += vec3<f32>(0.42, 0.30, 0.85) * smoothstep(0.25, 1.0, b2 * 0.5 + 0.5) * 0.30;
    glass_col = mix(glass_col, tone, 0.26) * 0.88;

    // Rounded-rect SDF panel, fresnel rim, specular sweep.
    let inset = vec2<f32>(14.0, 14.0);
    let half_size = res * 0.5 - inset;
    let centered = pos.xy - res * 0.5;
    let radius = 20.0;
    let q = abs(centered) - half_size + radius;
    let sdf = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
    let inside = smoothstep(1.2, -1.2, sdf);
    let rim = smoothstep(-26.0, 0.0, sdf) * (1.0 - smoothstep(-2.0, 1.5, sdf));
    let sweep_x = fract(t * 0.07) * (res.x + 260.0) - 130.0;
    let sweep = exp(-abs(pos.x - sweep_x) * 0.012) * inside * 0.14;
    let mouse_glow = exp(-length(pos.xy - u.mouse.xy) * 0.006) * inside * 0.16;
    var col = mix(backdrop * 0.7, glass_col, inside);
    col += tone * rim * 0.4;
    col += vec3<f32>(1.0) * sweep;
    col += tone * mouse_glow;
    col += tone * 0.05 * inside;
    return vec4<f32>(col, 1.0);
}}
"#
    )
}

/// Spawns/syncs the native `wgpu` glass stage into `bounds` (same child-HWND
/// pattern as the split preview's GPU viewport).
#[allow(clippy::too_many_arguments)]
fn sync_glass_stage(
    slot: &Rc<RefCell<Option<GpuViewportHost>>>,
    err_slot: &Rc<RefCell<Option<String>>>,
    tone_slot: &Rc<RefCell<GlassTone>>,
    tone: GlassTone,
    bounds: Bounds<Pixels>,
    visible: bool,
    window: &mut Window,
) {
    let should_show =
        visible && f32::from(bounds.size.width) >= 16. && f32::from(bounds.size.height) >= 16.;
    let mut guard = slot.borrow_mut();
    if guard.is_none() {
        if !should_show || err_slot.borrow().is_some() {
            return;
        }
        match GpuViewportHost::spawn(
            window,
            bounds,
            GpuMode::Shader,
            Some(glass_shader_source(tone)),
            None,
            None,
        ) {
            Ok(host) => {
                *tone_slot.borrow_mut() = tone;
                *guard = Some(host);
            }
            Err(err) => {
                *err_slot.borrow_mut() =
                    Some(format!("Native WebGPU glass stage could not start: {err}"));
            }
        }
        return;
    }
    if let Some(host) = guard.as_mut() {
        if *tone_slot.borrow() != tone {
            host.set_shader_source(glass_shader_source(tone));
            *tone_slot.borrow_mut() = tone;
        }
        host.sync_bounds(bounds, should_show, window);
    }
}

/// Returns `color` at the given opacity (0.0–1.0, clamped).
pub fn translucent(mut color: Hsla, alpha: f32) -> Hsla {
    color.a = alpha.clamp(0.0, 1.0);
    color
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

/// Frosted-glass floating panel: translucent elevated card with a header
/// (title + badges) over arbitrary children.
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
            .w(px(self.width))
            .max_h(px(560.))
            .radius_surface()
            .border_1()
            .border_color(translucent(c::border_strong(), 0.65))
            .bg(translucent(c::elevated(), 0.82))
            .shadow_lg()
            .occlude()
            .p_3()
            .gap_2()
            .child(header);
        for child in self.children {
            card = card.child(child);
        }
        card
    }
}

impl Workspace {
    /// Experimental GlassPanel showcase overlay (title-bar `Glass` chip).
    pub(crate) fn glass_demo_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.glass_demo_open {
            if let Some(host) = self.glass_gpu.borrow_mut().as_mut() {
                host.set_visible(false);
            }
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

        let panel = GlassPanel::new("glass-demo", "GlassPanel — Experimental")
            .width(400.)
            .subtitle("Frosted dashboard components for GPUI")
            .badge(GlassBadge::new("LIVE").tone(GlassTone::Live).dot())
            .badge(GlassBadge::new("v0.1").tone(GlassTone::Forge))
            .child(tone_row)
            .child({
                let gpu_slot = self.glass_gpu.clone();
                let err_slot = self.glass_gpu_error.clone();
                let tone_applied = self.glass_gpu_tone.clone();
                let tone = self.glass_tone;
                let gpu_err = self.glass_gpu_error.borrow().clone();
                div()
                    .relative()
                    .w_full()
                    .h(px(190.))
                    .radius_control()
                    .overflow_hidden()
                    .bg(c::editor_dark())
                    .when_some(gpu_err, |stage, msg| {
                        stage.child(div().p_3().text_meta().text_color(c::red()).child(msg))
                    })
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                sync_glass_stage(
                                    &gpu_slot,
                                    &err_slot,
                                    &tone_applied,
                                    tone,
                                    bounds,
                                    true,
                                    window,
                                );
                            },
                        )
                        .size_full(),
                    )
            })
            .child({
                let mut row = h_flex().flex_wrap().gap_1().items_center();
                row = row.child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .child("Shader tone:"),
                );
                for (id, label, tone) in [
                    ("gt-accent", "Accent", GlassTone::Accent),
                    ("gt-success", "Success", GlassTone::Success),
                    ("gt-warn", "Warn", GlassTone::Warn),
                    ("gt-error", "Error", GlassTone::Error),
                    ("gt-forge", "Forge", GlassTone::Forge),
                    ("gt-neutral", "Neutral", GlassTone::Neutral),
                ] {
                    let btn = Button::new(id).xsmall().label(label);
                    let btn = if self.glass_tone == tone {
                        btn.primary()
                    } else {
                        btn.ghost()
                    };
                    row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                        this.glass_tone = tone;
                        cx.notify();
                    })));
                }
                row
            })
            .child(div().text_meta().text_color(c::text_subtle()).child(
                "Live WGSL shader on a native wgpu child surface: fbm frost refraction, \
                 SDF rounded rect, fresnel rim, specular sweep. Move the mouse over the \
                 stage — the light follows.",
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
