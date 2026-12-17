//! Reusable GPUI video-game HUD component kit powered by Velum's native DX11
//! HLSL SDF material shaders (`app/vendor/gpui-pre-windows/src/shaders.hlsl`).
//!
//! Every surface uses analytical per-corner 45° chamfered SDF geometry,
//! machined bevel lighting, luminous accent rails, procedural micro-grids, and
//! slanted segmented energy gauges rendered directly inside GPUI's native
//! `Quad` pass (zero extra draw calls, zero HWND z-order issues, 0% idle GPU
//! under demand-driven vsync, and live theme adaptation via `crate::palette`).

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{h_flex, v_flex, Icon, IconName, StyledExt as _};

use crate::motion;
use crate::palette as c;
use crate::ui::UiStyled as _;

/// Sentinel angle base in `gpui::linear_gradient` that routes a `Quad` into
/// Velum's HLSL HUD shader dispatcher (`shaders.hlsl::hud_quad_fragment`).
/// Normal CSS gradients stay in `0.0..=360.0` and never collide with this band.
const HUD_SENTINEL_BASE: f32 = 10_000.0;

const MAT_PANEL: f32 = HUD_SENTINEL_BASE + 1.0;
const MAT_TILE: f32 = HUD_SENTINEL_BASE + 2.0;
const MAT_BUTTON: f32 = HUD_SENTINEL_BASE + 3.0;
const MAT_GAUGE: f32 = HUD_SENTINEL_BASE + 4.0;
const MAT_STAGE: f32 = HUD_SENTINEL_BASE + 5.0;
const MAT_BADGE: f32 = HUD_SENTINEL_BASE + 6.0;
const MAT_CHROME_BAR: f32 = HUD_SENTINEL_BASE + 7.0;
const MAT_MODAL: f32 = HUD_SENTINEL_BASE + 8.0;
const MAT_RING_DIAL: f32 = HUD_SENTINEL_BASE + 9.0;

/// Typed constructors for Velum's HLSL HUD shader materials.
pub struct HudMaterial;

impl HudMaterial {
    /// Machined chamfered HUD plate with top-left energy rail, 3D bevel
    /// catchlight, subtle dot grid, and optional corner reticle brackets.
    pub fn panel(surface: Hsla, accent: Hsla, rail_span: f32, bracket_scale: f32) -> Background {
        linear_gradient(
            MAT_PANEL,
            linear_color_stop(surface, rail_span.clamp(0.05, 1.0)),
            linear_color_stop(accent, bracket_scale.clamp(0.0, 1.5)),
        )
    }

    /// Telemetry KPI stat tile with left vertical glowing spine, dot-matrix
    /// texture, reactive hover sheen, and optional live pulse.
    pub fn tile(surface: Hsla, accent: Hsla, hover_boost: f32, pulse_amp: f32) -> Background {
        linear_gradient(
            MAT_TILE,
            linear_color_stop(surface, hover_boost.clamp(0.0, 1.0)),
            linear_color_stop(accent, pulse_amp.clamp(0.0, 1.0)),
        )
    }

    /// Machined tactical command button (`charge`: 0.0 = secondary, 0.45 =
    /// hover, 0.85+ = primary CTA; `sheen_pos`: 0.0..=1.0).
    pub fn button(surface: Hsla, accent: Hsla, charge: f32, sheen_pos: f32) -> Background {
        linear_gradient(
            MAT_BUTTON,
            linear_color_stop(surface, charge.clamp(0.0, 1.0)),
            linear_color_stop(accent, sheen_pos.clamp(0.0, 1.0)),
        )
    }

    /// Segmented slanted GPU energy / telemetry gauge (`fill_ratio`: 0.0..=1.0,
    /// `segments`: 4..=32 discrete slanted cells).
    pub fn gauge(track: Hsla, accent: Hsla, fill_ratio: f32, segments: u8) -> Background {
        linear_gradient(
            MAT_GAUGE,
            linear_color_stop(track, fill_ratio.clamp(0.0, 1.0)),
            linear_color_stop(accent, (segments.clamp(4, 32)) as f32),
        )
    }

    /// Hero command deck stage with dual-scale procedural blueprint grid,
    /// crosshair reticles, radial key-light bloom, and bottom horizon beam.
    pub fn stage(surface: Hsla, accent: Hsla, grid_amp: f32, beam_x: f32) -> Background {
        linear_gradient(
            MAT_STAGE,
            linear_color_stop(surface, grid_amp.clamp(0.0, 1.0)),
            linear_color_stop(accent, beam_x.clamp(0.05, 0.95)),
        )
    }

    /// Micro-chamfered telemetry status badge with luminous border & core wash.
    pub fn badge(surface: Hsla, accent: Hsla, glow: f32) -> Background {
        linear_gradient(
            MAT_BADGE,
            linear_color_stop(surface, glow.clamp(0.0, 1.0)),
            linear_color_stop(accent, 0.0),
        )
    }

    /// Full-bleed machined cockpit rail (title bar, panel header bar, status bar).
    /// `top_edge = false` puts the glowing hairline on the bottom edge (top bar);
    /// `top_edge = true` puts it on the top edge (bottom status bar).
    pub fn chrome_bar(surface: Hsla, accent: Hsla, top_edge: bool, focus_x: f32) -> Background {
        linear_gradient(
            MAT_CHROME_BAR,
            linear_color_stop(surface, if top_edge { 1.0 } else { 0.0 }),
            linear_color_stop(accent, focus_x.clamp(0.05, 0.95)),
        )
    }

    /// Elevated chamfered command frame for Command Palette, modals, and the
    /// Agent Composer (`focus_energy`: 0.0..=1.0, `bracket_scale`: 0.0..=1.2).
    pub fn modal(surface: Hsla, accent: Hsla, focus_energy: f32, bracket_scale: f32) -> Background {
        linear_gradient(
            MAT_MODAL,
            linear_color_stop(surface, focus_energy.clamp(0.0, 1.0)),
            linear_color_stop(accent, bracket_scale.clamp(0.0, 1.2)),
        )
    }

    /// Glowing analytical radial ring dial (`fill_ratio`: 0.0..=1.0 clockwise
    /// from 12 o'clock, `ring_thickness`: 0.07..=0.22 of dial diameter).
    pub fn ring_dial(
        surface: Hsla,
        accent: Hsla,
        fill_ratio: f32,
        ring_thickness: f32,
    ) -> Background {
        linear_gradient(
            MAT_RING_DIAL,
            linear_color_stop(surface, fill_ratio.clamp(0.0, 1.0)),
            linear_color_stop(accent, ring_thickness.clamp(0.07, 0.22)),
        )
    }
}

/// Crisp architectural bento radii (tight, sleek, zero chunky bubbles).
pub trait HudChamfer: Styled + Sized {
    fn chamfer_stage(self) -> Self {
        self.rounded(px(10.))
    }

    fn chamfer_panel(self) -> Self {
        self.rounded(px(9.))
    }

    fn chamfer_tile(self) -> Self {
        self.rounded(px(8.))
    }

    fn chamfer_button(self) -> Self {
        self.rounded(px(6.))
    }

    fn chamfer_badge(self) -> Self {
        self.rounded(px(5.))
    }

    fn chamfer_gauge(self) -> Self {
        self.rounded_full()
    }

    fn chamfer_modal(self) -> Self {
        self.rounded(px(10.))
    }
}

impl<T: Styled> HudChamfer for T {}

/// Picks high-contrast foreground text (deep obsidian vs crisp white) for a
/// charged primary HUD button regardless of the active theme's accent color.
pub fn contrast_fg(bg: Hsla) -> Hsla {
    let rgb = bg.to_rgb();
    let luma = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
    if luma > 0.52 {
        gpui::rgb(0x10131a).into()
    } else {
        gpui::rgb(0xf6f8fc).into()
    }
}

/// Calm tablet-style section header with generous whitespace and subtle note.
pub fn hud_section_header(
    _index: &'static str,
    title: &'static str,
    right_note: Option<String>,
    _accent: Hsla,
) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .px_1()
        .pt_1()
        .gap_2()
        .child(
            div()
                .text_label()
                .font_semibold()
                .text_color(c::text_muted())
                .child(title),
        )
        .when_some(right_note, |row, note| {
            row.child(
                div()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .child(note),
            )
        })
        .into_any_element()
}

/// Micro-chamfered shader status chip (`ONLINE`, `READY`, `2 RUNNING`, etc.).
pub fn hud_badge(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    accent: Hsla,
    live: bool,
) -> AnyElement {
    let label: SharedString = label.into();
    let dot_id = id.into();
    let dot = if live {
        motion::breathe(
            dot_id,
            div().size(px(6.)).rounded_full().flex_none(),
            accent,
            |d, col| d.bg(col),
        )
        .into_any_element()
    } else {
        div()
            .size(px(5.))
            .rounded_full()
            .flex_none()
            .bg(accent)
            .into_any_element()
    };

    h_flex()
        .items_center()
        .gap_1p5()
        .px_2()
        .h(px(20.))
        .flex_none()
        .chamfer_badge()
        .border_1()
        .border_color(accent.opacity(0.55))
        .bg(HudMaterial::badge(
            c::editor_dark(),
            accent,
            if live { 0.85 } else { 0.35 },
        ))
        .child(dot)
        .child(
            div()
                .text_caption()
                .font_semibold()
                .text_color(if c::is_dark() { c::text() } else { accent })
                .child(label),
        )
        .into_any_element()
}

/// Glowing radial ring dial rendered natively by DX12 WGSL (`MAT_RING_DIAL`)
/// with centered crisp value readout.
#[allow(dead_code)]
pub fn hud_ring_dial(
    diameter: Pixels,
    ratio: f32,
    thickness: f32,
    value_text: impl Into<SharedString>,
    sub_label: Option<SharedString>,
    accent: Hsla,
) -> AnyElement {
    let val_size = if diameter >= px(90.) {
        px(20.)
    } else {
        px(12.)
    };
    v_flex()
        .size(diameter)
        .flex_none()
        .items_center()
        .justify_center()
        .bg(HudMaterial::ring_dial(
            c::surface(),
            accent,
            ratio,
            thickness,
        ))
        .child(
            div()
                .text_size(val_size)
                .font_semibold()
                .text_color(c::text())
                .child(value_text.into()),
        )
        .when_some(sub_label, |col, sub| {
            col.child(div().text_caption().text_color(c::text_subtle()).child(sub))
        })
        .into_any_element()
}

/// GPU-tweened radial ring dial (`MAT_RING_DIAL`): smoothly sweeps its luminous
/// arc from `0.0 -> ratio` over `motion::HERO_SWEEP` with `ease_out_expo`, then
/// rests cleanly with zero idle frames.
pub fn hud_ring_dial_animated(
    id: impl Into<ElementId>,
    diameter: Pixels,
    ratio: f32,
    thickness: f32,
    value_text: impl Into<SharedString>,
    sub_label: Option<SharedString>,
    accent: Hsla,
) -> AnyElement {
    let val_size = if diameter >= px(90.) {
        px(20.)
    } else {
        px(12.)
    };
    let surface = c::surface();
    let target = ratio.clamp(0.0, 1.0);
    v_flex()
        .size(diameter)
        .flex_none()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(val_size)
                .font_semibold()
                .text_color(c::text())
                .child(value_text.into()),
        )
        .when_some(sub_label, |col, sub| {
            col.child(div().text_caption().text_color(c::text_subtle()).child(sub))
        })
        .with_animation(
            id,
            Animation::new(motion::HERO_SWEEP).with_easing(motion::ease_out_expo),
            move |el, t| {
                let sweep = (target * motion::clamp01(t)).clamp(0.0, 1.0);
                el.bg(HudMaterial::ring_dial(surface, accent, sweep, thickness))
            },
        )
        .into_any_element()
}

/// Standalone GPU-shaded segmented slanted energy bar.
pub fn hud_gauge_bar(ratio: f32, segments: u8, accent: Hsla, height: Pixels) -> AnyElement {
    div()
        .w_full()
        .h(height)
        .chamfer_gauge()
        .border_1()
        .border_color(c::border_strong())
        .bg(HudMaterial::gauge(
            c::editor_dark(),
            accent,
            ratio,
            segments,
        ))
        .into_any_element()
}

/// GPU-tweened luminous slider bar (`MAT_GAUGE`): smoothly glides fill and tip
/// glow from `0.0 -> ratio` over `motion::GAUGE_SWEEP` with `ease_out_expo`.
pub fn hud_gauge_bar_animated(
    id: impl Into<ElementId>,
    ratio: f32,
    segments: u8,
    accent: Hsla,
    height: Pixels,
) -> AnyElement {
    let track = c::editor_dark();
    let target = ratio.clamp(0.0, 1.0);
    div()
        .w_full()
        .h(height)
        .chamfer_gauge()
        .border_1()
        .border_color(c::border_strong())
        .with_animation(
            id,
            Animation::new(motion::GAUGE_SWEEP).with_easing(motion::ease_out_expo),
            move |el, t| {
                let fill = (target * motion::clamp01(t)).clamp(0.0, 1.0);
                el.bg(HudMaterial::gauge(track, accent, fill, segments))
            },
        )
        .into_any_element()
}

/// Labeled GPU-shaded telemetry gauge with header caption and value readout.
#[allow(dead_code)]
pub fn hud_gauge(
    label: impl Into<SharedString>,
    readout: impl Into<SharedString>,
    ratio: f32,
    segments: u8,
    accent: Hsla,
) -> AnyElement {
    v_flex()
        .w_full()
        .gap_1()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_caption()
                        .font_semibold()
                        .text_color(c::text_subtle())
                        .child(label.into()),
                )
                .child(
                    div()
                        .text_caption()
                        .font_semibold()
                        .text_color(accent)
                        .child(readout.into()),
                ),
        )
        .child(hud_gauge_bar(ratio, segments, accent, px(5.)))
        .into_any_element()
}

/// Labeled GPU-tweened telemetry gauge whose bar smoothly sweeps on mount.
pub fn hud_gauge_animated(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    readout: impl Into<SharedString>,
    ratio: f32,
    segments: u8,
    accent: Hsla,
) -> AnyElement {
    v_flex()
        .w_full()
        .gap_1()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_caption()
                        .font_semibold()
                        .text_color(c::text_subtle())
                        .child(label.into()),
                )
                .child(
                    div()
                        .text_caption()
                        .font_semibold()
                        .text_color(accent)
                        .child(readout.into()),
                ),
        )
        .child(hud_gauge_bar_animated(id, ratio, segments, accent, px(5.)))
        .into_any_element()
}

/// Structured two-column key/value telemetry row inside a `HudPanel`.
#[allow(dead_code)]
pub fn hud_metric_row(
    key: impl Into<SharedString>,
    value: impl Into<SharedString>,
    value_color: Option<Hsla>,
) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .py(px(3.))
        .border_b_1()
        .border_color(c::border().opacity(0.45))
        .child(
            div()
                .text_caption()
                .font_semibold()
                .text_color(c::text_subtle())
                .flex_none()
                .child(key.into()),
        )
        .child(
            div()
                .text_meta()
                .font_medium()
                .text_color(value_color.unwrap_or_else(c::text))
                .truncate()
                .child(value.into()),
        )
        .into_any_element()
}

/// Click callback stored on interactive HUD components.
type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Interactive chamfered tactical command button powered by `MAT_BUTTON`.
pub struct HudButton {
    id: ElementId,
    label: SharedString,
    icon: Option<IconName>,
    accent: Hsla,
    primary: bool,
    compact: bool,
    fill_width: bool,
    meta: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl HudButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            accent: c::accent(),
            primary: false,
            compact: false,
            fill_width: false,
            meta: None,
            on_click: None,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn accent(mut self, accent: Hsla) -> Self {
        self.accent = accent;
        self
    }

    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }

    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    #[allow(dead_code)]
    pub fn fill_width(mut self) -> Self {
        self.fill_width = true;
        self
    }

    pub fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some(meta.into());
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    pub fn build(self) -> AnyElement {
        let surface = c::element();
        let accent = self.accent;
        let rest_charge = if self.primary { 0.88 } else { 0.04 };
        let hover_charge = if self.primary { 1.0 } else { 0.44 };
        let fg = if self.primary {
            contrast_fg(accent)
        } else {
            c::text()
        };
        let icon_fg = if self.primary { fg } else { accent };
        let height = if self.compact { px(24.) } else { px(28.) };

        let mut btn = h_flex()
            .id(self.id)
            .items_center()
            .justify_center()
            .gap_1p5()
            .h(height)
            .px(if self.compact { px(10.) } else { px(12.) })
            .when(self.fill_width, |d| d.w_full())
            .when(!self.fill_width, |d| d.flex_none())
            .cursor_pointer()
            .chamfer_button()
            .border_1()
            .border_color(if self.primary {
                accent.opacity(0.85)
            } else {
                c::border().opacity(0.65)
            })
            .bg(HudMaterial::button(surface, accent, rest_charge, 0.22))
            .hover(move |s| {
                s.border_color(accent)
                    .bg(HudMaterial::button(surface, accent, hover_charge, 0.68))
            })
            .when_some(self.icon, |row, icon| {
                row.child(Icon::new(icon).size(px(13.)).text_color(icon_fg))
            })
            .child(
                div()
                    .text_meta()
                    .font_semibold()
                    .text_color(fg)
                    .child(self.label),
            )
            .when_some(self.meta, |row, meta| {
                row.child(
                    div()
                        .text_caption()
                        .text_color(if self.primary {
                            fg.opacity(0.8)
                        } else {
                            c::text_subtle()
                        })
                        .child(meta),
                )
            });

        if let Some(handler) = self.on_click {
            btn = btn.on_click(move |ev, window, cx| handler(ev, window, cx));
        }

        btn.into_any_element()
    }
}

/// Clickable chamfered telemetry KPI tile powered by `MAT_TILE` + optional
/// inline GPU `HudGauge`.
#[allow(dead_code)]
pub struct HudStatTile {
    id: ElementId,
    label: SharedString,
    value: SharedString,
    sub: SharedString,
    icon: Option<IconName>,
    accent: Hsla,
    gauge: Option<(f32, u8)>,
    live: bool,
    on_click: Option<ClickHandler>,
}

#[allow(dead_code)]
impl HudStatTile {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value: value.into(),
            sub: SharedString::default(),
            icon: None,
            accent: c::accent(),
            gauge: None,
            live: false,
            on_click: None,
        }
    }

    pub fn sub(mut self, sub: impl Into<SharedString>) -> Self {
        self.sub = sub.into();
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn accent(mut self, accent: Hsla) -> Self {
        self.accent = accent;
        self
    }

    pub fn gauge(mut self, ratio: f32, segments: u8) -> Self {
        self.gauge = Some((ratio, segments));
        self
    }

    pub fn live(mut self, live: bool) -> Self {
        self.live = live;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    pub fn build(self) -> AnyElement {
        let surface = c::surface();
        let accent = self.accent;
        let pulse = if self.live { 0.55 } else { 0.0 };
        let clickable = self.on_click.is_some();

        let mut tile = v_flex()
            .id(self.id)
            .flex_1()
            .min_w(px(136.))
            .h(px(90.))
            .p_3()
            .justify_between()
            .chamfer_tile()
            .border_1()
            .border_color(c::border().opacity(0.60))
            .bg(HudMaterial::tile(surface, accent, 0.0, pulse))
            .when(clickable, |el| {
                el.cursor_pointer().hover(move |s| {
                    s.border_color(accent.opacity(0.75))
                        .bg(HudMaterial::tile(surface, accent, 0.85, pulse))
                })
            })
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_caption()
                            .font_medium()
                            .text_color(c::text_subtle())
                            .truncate()
                            .child(self.label),
                    )
                    .when_some(self.icon, |row, icon| {
                        row.child(Icon::new(icon).size(px(13.)).text_color(accent))
                    }),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(24.))
                            .font_semibold()
                            .text_color(c::text())
                            .child(self.value),
                    )
                    .when_some(self.gauge, |col, (ratio, segs)| {
                        col.child(hud_gauge_bar(ratio, segs, accent, px(4.)))
                    }),
            )
            .child(
                div()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .truncate()
                    .child(self.sub),
            );

        if let Some(handler) = self.on_click {
            tile = tile.on_click(move |ev, window, cx| handler(ev, window, cx));
        }

        tile.into_any_element()
    }
}

/// Machined chamfered subsystem panel powered by `MAT_PANEL`.
pub struct HudPanel {
    title: SharedString,
    kicker: Option<SharedString>,
    icon: Option<IconName>,
    accent: Hsla,
    badge: Option<AnyElement>,
    rail_span: f32,
    children: Vec<AnyElement>,
    footer: Vec<AnyElement>,
}

impl HudPanel {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            kicker: None,
            icon: None,
            accent: c::accent(),
            badge: None,
            rail_span: 0.36,
            children: Vec::new(),
            footer: Vec::new(),
        }
    }

    pub fn kicker(mut self, kicker: impl Into<SharedString>) -> Self {
        self.kicker = Some(kicker.into());
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn accent(mut self, accent: Hsla) -> Self {
        self.accent = accent;
        self
    }

    pub fn badge(mut self, badge: impl IntoElement) -> Self {
        self.badge = Some(badge.into_any_element());
        self
    }

    pub fn rail_span(mut self, span: f32) -> Self {
        self.rail_span = span;
        self
    }

    pub fn child(mut self, el: impl IntoElement) -> Self {
        self.children.push(el.into_any_element());
        self
    }

    pub fn footer_action(mut self, el: impl IntoElement) -> Self {
        self.footer.push(el.into_any_element());
        self
    }

    pub fn build(self) -> AnyElement {
        let accent = self.accent;
        let mut card = v_flex()
            .flex_1()
            .min_w(px(220.))
            .p_3p5()
            .gap_2p5()
            .chamfer_panel()
            .border_1()
            .border_color(c::border().opacity(0.60))
            .bg(HudMaterial::panel(
                c::surface(),
                accent,
                self.rail_span,
                0.9,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(c::border().opacity(0.32))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .when_some(self.icon, |row, icon| {
                                row.child(
                                    h_flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(26.))
                                        .flex_none()
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(accent.opacity(0.30))
                                        .bg(HudMaterial::badge(c::editor_dark(), accent, 0.30))
                                        .child(Icon::new(icon).size(px(13.)).text_color(accent)),
                                )
                            })
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .when_some(self.kicker, |col, kicker| {
                                        col.child(
                                            div()
                                                .text_caption()
                                                .font_semibold()
                                                .text_color(accent)
                                                .child(kicker),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_body()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .truncate()
                                            .child(self.title),
                                    ),
                            ),
                    )
                    .when_some(self.badge, |row, badge| row.child(badge)),
            );

        let mut body = v_flex().flex_1().gap_1p5();
        for child in self.children {
            body = body.child(child);
        }
        card = card.child(body);

        if !self.footer.is_empty() {
            let mut bar = h_flex().w_full().items_center().flex_wrap().gap_2().pt_1();
            for act in self.footer {
                bar = bar.child(act);
            }
            card = card.child(bar);
        }

        card.into_any_element()
    }
}

/// Hero command deck header frame powered by `MAT_STAGE`.
pub struct HudStage {
    kicker: SharedString,
    title: SharedString,
    subtitle: SharedString,
    accent: Hsla,
    badges: Vec<AnyElement>,
    actions: Vec<AnyElement>,
}

impl HudStage {
    pub fn new(
        kicker: impl Into<SharedString>,
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
    ) -> Self {
        Self {
            kicker: kicker.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            accent: c::accent(),
            badges: Vec::new(),
            actions: Vec::new(),
        }
    }

    pub fn accent(mut self, accent: Hsla) -> Self {
        self.accent = accent;
        self
    }

    pub fn badge(mut self, badge: impl IntoElement) -> Self {
        self.badges.push(badge.into_any_element());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub fn build(self) -> AnyElement {
        let accent = self.accent;
        let mut badge_row = h_flex().items_center().flex_wrap().gap_2();
        badge_row = badge_row.child(
            div()
                .text_caption()
                .font_semibold()
                .text_color(accent)
                .child(self.kicker),
        );
        for b in self.badges {
            badge_row = badge_row.child(b);
        }

        let mut action_row = h_flex().items_center().flex_wrap().gap_2();
        for a in self.actions {
            action_row = action_row.child(a);
        }

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_3()
            .p_3p5()
            .chamfer_stage()
            .border_1()
            .border_color(c::border().opacity(0.60))
            .bg(HudMaterial::stage(c::surface(), accent, 0.72, 0.22))
            .child(
                v_flex()
                    .gap_1()
                    .min_w_0()
                    .child(badge_row)
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(24.))
                            .font_semibold()
                            .text_color(c::text())
                            .truncate()
                            .child(self.title),
                    )
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .truncate()
                            .child(self.subtitle),
                    ),
            )
            .child(action_row)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::Hsla;

    use super::{
        contrast_fg, HudMaterial, MAT_BADGE, MAT_BUTTON, MAT_CHROME_BAR, MAT_GAUGE, MAT_MODAL,
        MAT_PANEL, MAT_RING_DIAL, MAT_STAGE, MAT_TILE,
    };

    #[test]
    fn hud_material_sentinels_never_collide_with_css_gradients() {
        let mats = [
            MAT_PANEL,
            MAT_TILE,
            MAT_BUTTON,
            MAT_GAUGE,
            MAT_STAGE,
            MAT_BADGE,
            MAT_CHROME_BAR,
            MAT_MODAL,
            MAT_RING_DIAL,
        ];
        for (i, &m) in mats.iter().enumerate() {
            assert!(m >= 10_000.0, "material {i} fell below sentinel band");
            for &other in &mats[i + 1..] {
                assert_ne!(m, other, "duplicate material sentinel");
            }
        }
    }

    #[test]
    fn contrast_fg_picks_dark_text_on_bright_accents_and_light_on_dark() {
        let gold: Hsla = gpui::rgb(0xe5a93c).into();
        let deep_blue: Hsla = gpui::rgb(0x1e3a8a).into();
        let fg_gold = contrast_fg(gold).to_rgb();
        let fg_blue = contrast_fg(deep_blue).to_rgb();
        assert!(fg_gold.r < 0.2 && fg_gold.g < 0.2);
        assert!(fg_blue.r > 0.9 && fg_blue.g > 0.9);
    }

    #[test]
    fn material_constructors_produce_distinct_backgrounds() {
        let s: Hsla = gpui::rgb(0x2f343e).into();
        let a: Hsla = gpui::rgb(0x74ade8).into();
        assert_ne!(
            HudMaterial::panel(s, a, 0.35, 1.0),
            HudMaterial::tile(s, a, 0.0, 0.0)
        );
        assert_ne!(
            HudMaterial::button(s, a, 0.0, 0.2),
            HudMaterial::button(s, a, 1.0, 0.8)
        );
        assert_ne!(
            HudMaterial::gauge(s, a, 0.25, 12),
            HudMaterial::gauge(s, a, 0.75, 12)
        );
        assert_ne!(
            HudMaterial::stage(s, a, 0.8, 0.2),
            HudMaterial::badge(s, a, 0.5)
        );
        assert_ne!(
            HudMaterial::chrome_bar(s, a, false, 0.2),
            HudMaterial::modal(s, a, 0.8, 0.8)
        );
    }
}
