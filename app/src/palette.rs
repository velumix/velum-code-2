//! Live workspace colors.
//!
//! Every theme — the four built-ins and any imported Zed or VS Code theme — is
//! converted by `crate::themes` into a [`ThemeColors`]: the 16 base colors the
//! chrome was first built on, plus named [`Roles`] (title bar, status bar,
//! tabs, panels, popovers, focus, status, git, terminal, …) that carry what the
//! source theme says about each part of the UI. Built-ins are Zed-format theme
//! files (`assets/themes/*.json`) loaded through the same converter as
//! imported themes, so the two paths cannot drift apart.
//!
//! Chrome reads these getters directly, so a theme switch updates every dock,
//! toolbar, modal and editor highlight together.
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    LazyLock, RwLock,
};

use gpui::{rgb, rgba, Hsla};
use gpui_component::ThemeMode;
use serde::{Deserialize, Serialize};

use crate::themes::{self, InstalledTheme};

const ONE_DARK_JSON: &str = include_str!("../assets/themes/one-dark.json");
const ONE_LIGHT_JSON: &str = include_str!("../assets/themes/one-light.json");
const TOKYO_NIGHT_JSON: &str = include_str!("../assets/themes/tokyo-night.json");
const CATPPUCCIN_MOCHA_JSON: &str = include_str!("../assets/themes/catppuccin-mocha.json");
const HERMES_OBSIDIAN_JSON: &str = include_str!("../assets/themes/hermes-obsidian.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppTheme {
    OneDark = 0,
    OneLight = 1,
    TokyoNight = 2,
    CatppuccinMocha = 3,
    HermesObsidian = 4,
}

impl AppTheme {
    pub const ALL: &'static [AppTheme] = &[
        AppTheme::OneDark,
        AppTheme::OneLight,
        AppTheme::TokyoNight,
        AppTheme::CatppuccinMocha,
        AppTheme::HermesObsidian,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::OneDark => "one-dark",
            Self::OneLight => "one-light",
            Self::TokyoNight => "tokyo-night",
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::HermesObsidian => "hermes-obsidian",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id {
            "one-light" => Self::OneLight,
            "tokyo-night" => Self::TokyoNight,
            "catppuccin-mocha" => Self::CatppuccinMocha,
            "hermes-obsidian" => Self::HermesObsidian,
            _ => Self::OneDark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OneDark => "One Dark",
            Self::OneLight => "One Light",
            Self::TokyoNight => "Tokyo Night",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::HermesObsidian => "Hermes Obsidian",
        }
    }

    pub fn mode(self) -> ThemeMode {
        match self {
            Self::OneLight => ThemeMode::Light,
            _ => ThemeMode::Dark,
        }
    }

    /// The built-in theme's source file, in Zed's theme-family format.
    pub fn source_json(self) -> &'static str {
        match self {
            Self::OneDark => ONE_DARK_JSON,
            Self::OneLight => ONE_LIGHT_JSON,
            Self::TokyoNight => TOKYO_NIGHT_JSON,
            Self::CatppuccinMocha => CATPPUCCIN_MOCHA_JSON,
            Self::HermesObsidian => HERMES_OBSIDIAN_JSON,
        }
    }

    /// The built-in theme as converted by `crate::themes`.
    pub fn builtin(self) -> &'static InstalledTheme {
        &BUILTINS[self as usize]
    }

    /// The `gpui_component::ThemeConfig` JSON for this built-in theme.
    pub fn config_json(self) -> &'static str {
        &self.builtin().theme_config_json
    }
}

static BUILTINS: LazyLock<Vec<InstalledTheme>> = LazyLock::new(|| {
    AppTheme::ALL
        .iter()
        .map(|theme| {
            themes::convert_zed_theme_family("builtin", theme.source_json())
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("built-in theme {} failed to convert", theme.id()))
        })
        .collect()
});

static BUILTIN_COLORS: LazyLock<Vec<ThemeColors>> =
    LazyLock::new(|| BUILTINS.iter().map(InstalledTheme::colors).collect());

/// The 16 base colors every theme resolves to. Persisted as-is in the
/// extensions registry (`InstalledTheme::palette`), so field names are stable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Palette {
    pub bg: u32,
    pub surface: u32,
    pub editor_dark: u32,
    pub element: u32,
    pub element_hover: u32,
    pub element_selected: u32,
    pub border: u32,
    pub border_strong: u32,
    pub text: u32,
    pub text_muted: u32,
    pub text_placeholder: u32,
    pub accent: u32,
    pub green: u32,
    pub purple: u32,
    pub red: u32,
    pub yellow: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalPalette {
    pub ansi: [u32; 16],
    pub foreground: u32,
    pub background: u32,
    pub selection: u32,
    pub cursor: u32,
}

/// What a theme says about each named part of the UI. Colors are `0xRRGGBB`
/// (translucent source colors are composited over the surface beneath them),
/// except the `_rgba` fields, which keep alpha as `0xRRGGBBAA`.
///
/// Each role maps to a Zed theme key and a VS Code `colors` key (see
/// `crate::themes`); a theme that leaves one out gets [`Roles::derive`]'s value,
/// which reproduces how the chrome looked before roles existed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roles {
    // Chrome surfaces.
    pub title_bar: u32,
    pub title_bar_fg: u32,
    pub status_bar: u32,
    pub status_bar_fg: u32,
    pub activity_bar: u32,
    pub activity_bar_fg: u32,
    pub activity_bar_inactive_fg: u32,
    pub panel: u32,
    pub panel_fg: u32,
    /// Popovers, menus, modals and other floating surfaces.
    pub elevated: u32,
    pub tab_bar: u32,
    pub tab_active: u32,
    pub tab_active_fg: u32,
    pub tab_inactive: u32,
    pub tab_inactive_fg: u32,
    /// The accent line marking the active tab.
    pub tab_indicator: u32,
    // Focus, text and icons.
    pub border_focused: u32,
    pub text_accent: u32,
    pub icon: u32,
    pub icon_muted: u32,
    // Controls.
    pub button: u32,
    pub button_fg: u32,
    pub button_hover: u32,
    pub badge: u32,
    pub badge_fg: u32,
    // Diagnostics and status.
    pub error: u32,
    pub warning: u32,
    pub info: u32,
    pub success: u32,
    pub hint: u32,
    // Git decorations.
    pub git_added: u32,
    pub git_modified: u32,
    pub git_deleted: u32,
    pub git_ignored: u32,
    // Editor.
    pub line_number: u32,
    pub active_line_number: u32,
    pub active_line: u32,
    pub cursor: u32,
    pub selection_rgba: u32,
    pub scrollbar_thumb_rgba: u32,
    pub scrollbar_thumb_hover_rgba: u32,
    /// Backdrop behind modal dialogs.
    pub overlay_rgba: u32,
    pub terminal: TerminalPalette,
}

impl Roles {
    /// Role values for a theme that only defines the 16 base colors. These
    /// match what the chrome drew before roles existed, so a sparse theme looks
    /// exactly as it always did.
    pub fn derive(p: &Palette, is_light: bool) -> Self {
        let button_fg = readable_on(p.accent);
        Self {
            title_bar: p.surface,
            title_bar_fg: p.text,
            status_bar: p.surface,
            status_bar_fg: p.text_muted,
            activity_bar: p.surface,
            activity_bar_fg: p.text,
            activity_bar_inactive_fg: p.text_muted,
            panel: p.surface,
            panel_fg: p.text,
            elevated: p.surface,
            tab_bar: p.surface,
            tab_active: p.editor_dark,
            tab_active_fg: p.text,
            tab_inactive: p.surface,
            tab_inactive_fg: p.text_muted,
            tab_indicator: p.accent,
            border_focused: p.accent,
            text_accent: p.accent,
            icon: p.text_muted,
            icon_muted: p.text_placeholder,
            button: p.accent,
            button_fg,
            button_hover: shift(p.accent, if is_light { -12 } else { 14 }),
            badge: p.accent,
            badge_fg: button_fg,
            error: p.red,
            warning: p.yellow,
            info: p.accent,
            success: p.green,
            hint: p.text_muted,
            git_added: p.green,
            git_modified: p.yellow,
            git_deleted: p.red,
            git_ignored: p.text_placeholder,
            line_number: p.text_placeholder,
            active_line_number: p.text,
            active_line: p.surface,
            cursor: p.accent,
            selection_rgba: (p.accent << 8) | 0x3d,
            scrollbar_thumb_rgba: if is_light { 0x383a_4244 } else { 0xc8cc_d44d },
            scrollbar_thumb_hover_rgba: if is_light { 0x383a_4280 } else { 0xc8cc_d480 },
            overlay_rgba: 0x0000_0047,
            terminal: terminal_palette_for_custom(*p),
        }
    }
}

/// A fully resolved theme: what the getters below read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeColors {
    pub base: Palette,
    pub roles: Roles,
    pub is_light: bool,
    /// Tertiary label text: see [`subtle_text`].
    pub text_subtle: u32,
}

impl ThemeColors {
    pub fn new(base: Palette, roles: Roles, is_light: bool) -> Self {
        Self {
            text_subtle: subtle_text(&base),
            base,
            roles,
            is_light,
        }
    }
}

/// WCAG relative luminance of `0xRRGGBB`.
fn relative_luminance(hex: u32) -> f32 {
    let lin = |s: u32| {
        let c = ((hex >> s) & 0xff) as f32 / 255.;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
}

/// WCAG contrast ratio between two colors (1.0 to 21.0).
pub fn contrast(a: u32, b: u32) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Text for tertiary labels (counts, hints, section headers): the theme's
/// placeholder color, moved toward its muted color only as far as needed to
/// read at 4.5:1 on the chrome's backgrounds. Themes often make placeholder
/// text too faint for labels (One Dark's is 3.6:1 on its sidebar), and
/// `text_placeholder` stays for real placeholders and disabled text.
pub fn subtle_text(p: &Palette) -> u32 {
    const TARGET: f32 = 4.5;
    let backgrounds = [p.bg, p.surface, p.editor_dark];
    let worst = |c: u32| {
        backgrounds
            .iter()
            .map(|&bg| contrast(c, bg))
            .fold(f32::INFINITY, f32::min)
    };
    (0..=100)
        .step_by(5)
        .map(|pct| mix_rgb(p.text_placeholder, p.text_muted, pct))
        .find(|&c| worst(c) >= TARGET)
        .unwrap_or(p.text_muted)
}

fn luma(hex: u32) -> u32 {
    let r = (hex >> 16) & 0xff;
    let g = (hex >> 8) & 0xff;
    let b = hex & 0xff;
    (299 * r + 587 * g + 114 * b) / 1000
}

fn is_light_color(hex: u32) -> bool {
    luma(hex) > 140
}

/// Near-black or white, whichever reads on `bg`.
pub fn readable_on(bg: u32) -> u32 {
    if luma(bg) > 150 {
        0x151821
    } else {
        0xffffff
    }
}

/// Adds `delta` to each channel, clamped.
pub fn shift(color: u32, delta: i16) -> u32 {
    let ch = |s: u32| (((color >> s) & 0xff) as i16 + delta).clamp(0, 255) as u32;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn mix_rgb(a: u32, b: u32, weight_b_pct: u32) -> u32 {
    let w = weight_b_pct.min(100);
    let inv = 100 - w;
    let ch = |shift: u32| {
        let ca = (a >> shift) & 0xff;
        let cb = (b >> shift) & 0xff;
        ((ca * inv + cb * w) / 100).min(255)
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// A terminal palette built from the 16 base colors, for themes that define
/// no terminal colors of their own.
pub fn terminal_palette_for_custom(p: Palette) -> TerminalPalette {
    let bg = p.editor_dark;
    let light = is_light_color(bg);
    let cyan = mix_rgb(p.green, p.accent, 55);
    let boost = |col: u32| {
        if light {
            mix_rgb(col, 0x000000, 18)
        } else {
            mix_rgb(col, 0xffffff, 22)
        }
    };
    let (black, white, bright_black, bright_white) = if light {
        (
            p.text,
            p.text_placeholder,
            p.text_muted,
            mix_rgb(p.text, 0x000000, 35),
        )
    } else {
        (
            p.bg,
            p.text,
            p.text_placeholder,
            mix_rgb(p.text, 0xffffff, 40),
        )
    };
    TerminalPalette {
        ansi: [
            black,
            p.red,
            p.green,
            p.yellow,
            p.accent,
            p.purple,
            cyan,
            white,
            bright_black,
            boost(p.red),
            boost(p.green),
            boost(p.yellow),
            boost(p.accent),
            boost(p.purple),
            boost(cyan),
            bright_white,
        ],
        foreground: p.text,
        background: bg,
        selection: p.accent,
        cursor: p.accent,
    }
}

static ACTIVE_THEME: AtomicUsize = AtomicUsize::new(AppTheme::OneDark as usize);
static CUSTOM_COLORS: RwLock<Option<ThemeColors>> = RwLock::new(None);
/// The imported theme's display name, kept beside its colors.
static CUSTOM_NAME: RwLock<Option<String>> = RwLock::new(None);

pub fn set_active(theme: AppTheme) {
    if let Ok(mut guard) = CUSTOM_COLORS.write() {
        *guard = None;
    }
    if let Ok(mut guard) = CUSTOM_NAME.write() {
        *guard = None;
    }
    ACTIVE_THEME.store(theme as usize, Ordering::Relaxed);
}

/// Switches to an imported theme's colors (or back to the built-in, on `None`).
pub fn set_custom_colors(colors: Option<(ThemeColors, String)>) {
    let (colors, name) = colors.unzip();
    if let Ok(mut guard) = CUSTOM_COLORS.write() {
        *guard = colors;
    }
    if let Ok(mut guard) = CUSTOM_NAME.write() {
        *guard = name;
    }
}

/// The name of the theme in use: the imported one if any, else the built-in.
pub fn theme_name() -> String {
    CUSTOM_NAME
        .read()
        .ok()
        .and_then(|name| name.clone())
        .unwrap_or_else(|| active().label().to_owned())
}

pub fn preview_swatches(theme: AppTheme) -> [u32; 4] {
    let p = BUILTIN_COLORS[theme as usize].base;
    [p.bg, p.surface, p.accent, p.green]
}

pub fn active() -> AppTheme {
    match ACTIVE_THEME.load(Ordering::Relaxed) {
        1 => AppTheme::OneLight,
        2 => AppTheme::TokyoNight,
        3 => AppTheme::CatppuccinMocha,
        _ => AppTheme::OneDark,
    }
}

fn current() -> ThemeColors {
    if let Ok(guard) = CUSTOM_COLORS.read() {
        if let Some(custom) = *guard {
            return custom;
        }
    }
    BUILTIN_COLORS[active() as usize]
}

/// Returns `true` when the active theme (built-in or imported) is dark.
pub fn is_dark() -> bool {
    !current().is_light
}

/// Tertiary label text that still meets 4.5:1 (see [`subtle_text`]). Use
/// `text_placeholder` only for input placeholders and disabled text.
pub fn text_subtle() -> Hsla {
    rgb(current().text_subtle).into()
}

pub fn terminal_palette() -> TerminalPalette {
    current().roles.terminal
}

macro_rules! base_getters {
    ($($name:ident),* $(,)?) => {
        $(pub fn $name() -> Hsla { rgb(current().base.$name).into() })*
    };
}

base_getters!(
    bg,
    surface,
    editor_dark,
    element,
    element_hover,
    element_selected,
    border,
    border_strong,
    text,
    text_muted,
    text_placeholder,
    accent,
    green,
    purple,
    red,
    yellow,
);

/// Role getters. The chrome adopts these view by view; until a view does, it
/// keeps reading the base colors above, which is why some are not called yet.
macro_rules! role_getters {
    ($($name:ident),* $(,)?) => {
        $(#[allow(dead_code)] pub fn $name() -> Hsla { rgb(current().roles.$name).into() })*
    };
}

role_getters!(
    title_bar,
    title_bar_fg,
    status_bar,
    status_bar_fg,
    activity_bar,
    activity_bar_fg,
    activity_bar_inactive_fg,
    panel,
    panel_fg,
    elevated,
    tab_bar,
    tab_active,
    tab_active_fg,
    tab_inactive,
    tab_inactive_fg,
    tab_indicator,
    border_focused,
    text_accent,
    icon,
    icon_muted,
    button,
    button_fg,
    button_hover,
    badge,
    badge_fg,
    error,
    warning,
    info,
    success,
    hint,
    git_added,
    git_modified,
    git_deleted,
    git_ignored,
    cursor,
);

fn hsla_to_hex(color: Hsla) -> u32 {
    let c = color.to_rgb();
    let ch = |v: f32| ((v.clamp(0., 1.) * 255.).round() as u32) & 0xff;
    (ch(c.r) << 16) | (ch(c.g) << 8) | ch(c.b)
}

/// `color` made readable on the status bar (3:1, as for icons). A signal
/// that is too faint is blended toward the bar's text color only as far as it
/// needs, so green stays green: darker on a light bar, paler on a colored one
/// like VS Code's blue `statusBar.background`.
pub fn on_status_bar(color: Hsla) -> Hsla {
    let roles = current().roles;
    signal_on(color, roles.status_bar, roles.status_bar_fg)
}

fn signal_on(color: Hsla, bar: u32, bar_fg: u32) -> Hsla {
    const TARGET: f32 = 3.0;
    let hex = hsla_to_hex(color);
    if contrast(hex, bar) >= TARGET {
        return color;
    }
    (5..=100)
        .step_by(5)
        .map(|pct| mix_rgb(hex, bar_fg, pct))
        .find(|&c| contrast(c, bar) >= TARGET)
        .map_or_else(|| rgb(bar_fg).into(), |c| rgb(c).into())
}

#[allow(dead_code)]
pub fn selection() -> Hsla {
    rgba(current().roles.selection_rgba).into()
}

#[allow(dead_code)]
pub fn overlay() -> Hsla {
    rgba(current().roles.overlay_rgba).into()
}

#[cfg(test)]
mod tests {
    use gpui::{rgb, Hsla};
    use gpui_component::ThemeConfig;

    use super::{
        hsla_to_hex, signal_on, terminal_palette_for_custom, AppTheme, Palette, TerminalPalette,
        BUILTIN_COLORS,
    };

    /// The 16 base colors and terminal palettes the built-ins had before they
    /// became Zed-format files. Converting the files must reproduce them, so
    /// moving built-ins onto the shared converter changes nothing on screen.
    /// (One exception: `purple` now follows the theme's terminal magenta, the
    /// same rule imported themes use.)
    const LEGACY: [(Palette, [u32; 16], u32, u32); 5] = [
        (
            Palette {
                bg: 0x282c33,
                surface: 0x2f343e,
                editor_dark: 0x23272e,
                element: 0x3b414d,
                element_hover: 0x434a58,
                element_selected: 0x454a56,
                border: 0x363c46,
                border_strong: 0x464b57,
                text: 0xdce0e5,
                text_muted: 0xa9afbc,
                text_placeholder: 0x878a98,
                accent: 0x74ade8,
                green: 0xa1c181,
                purple: 0xc678dd,
                red: 0xd07277,
                yellow: 0xdec184,
            },
            [
                0x282c33, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdcdfe4,
                0x636d83, 0xea858b, 0xaad581, 0xffd885, 0x85c1ff, 0xd398eb, 0x6ed5de, 0xfafafa,
            ],
            0xdcdfe4,
            0x282c33,
        ),
        (
            Palette {
                bg: 0xfafafa,
                surface: 0xf0f0f1,
                editor_dark: 0xffffff,
                element: 0xe2e2e4,
                element_hover: 0xe5e5e6,
                element_selected: 0xd6e2fb,
                border: 0xdbdbdc,
                border_strong: 0xc5c5c7,
                text: 0x383a42,
                text_muted: 0x696c77,
                text_placeholder: 0x8e9099,
                accent: 0x4078f2,
                green: 0x50a14f,
                purple: 0xa626a4,
                red: 0xe45649,
                yellow: 0xc18401,
            },
            [
                0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0xa0a1a7,
                0x4f525e, 0xe06c75, 0x5ea85d, 0xd19a66, 0x528bff, 0xc678dd, 0x1b9cd2, 0x1e1e1e,
            ],
            0x383a42,
            0xfafafa,
        ),
        (
            Palette {
                bg: 0x1a1b26,
                surface: 0x1f2335,
                editor_dark: 0x16161e,
                element: 0x292e42,
                element_hover: 0x333952,
                element_selected: 0x364a82,
                border: 0x292e42,
                border_strong: 0x3b4261,
                text: 0xc0caf5,
                text_muted: 0x9aa5ce,
                text_placeholder: 0x565f89,
                accent: 0x7aa2f7,
                green: 0x9ece6a,
                purple: 0xbb9af7,
                red: 0xf7768e,
                yellow: 0xe0af68,
            },
            [
                0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                0x414868, 0xff899d, 0xb2df7c, 0xf0c078, 0x8db6ff, 0xcaabff, 0x96d9ff, 0xc0caf5,
            ],
            0xc0caf5,
            0x1a1b26,
        ),
        (
            Palette {
                bg: 0x1e1e2e,
                surface: 0x181825,
                editor_dark: 0x11111b,
                element: 0x313244,
                element_hover: 0x3b3d52,
                element_selected: 0x45475a,
                border: 0x313244,
                border_strong: 0x45475a,
                text: 0xcdd6f4,
                text_muted: 0xa6adc8,
                text_placeholder: 0x6c7086,
                accent: 0x89b4fa,
                green: 0xa6e3a1,
                purple: 0xf5c2e7,
                red: 0xf38ba8,
                yellow: 0xf9e2af,
            },
            [
                0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
                0x585b70, 0xf6a1b8, 0xb9ebb5, 0xfcebc2, 0xa2c5fc, 0xf8d2ee, 0xaae9de, 0xcdd6f4,
            ],
            0xcdd6f4,
            0x1e1e2e,
        ),
        (
            Palette {
                bg: 0x121318,
                surface: 0x181a21,
                editor_dark: 0x0e0f14,
                element: 0x222530,
                element_hover: 0x2c3040,
                element_selected: 0x342c1d,
                border: 0x212430,
                border_strong: 0x2d3140,
                text: 0xececf1,
                text_muted: 0xa3a7b8,
                text_placeholder: 0x6e7388,
                accent: 0xe5a93c,
                green: 0x7ec48c,
                purple: 0xb892f0,
                red: 0xe06c75,
                yellow: 0xf0c068,
            },
            [
                0x121318, 0xe06c75, 0x7ec48c, 0xe5a93c, 0x74ade8, 0xb892f0, 0x68c7c1, 0xc6c9d6,
                0x52576b, 0xf28b93, 0x9bdca8, 0xffd166, 0x94c4f7, 0xcfaef7, 0x89ded8, 0xf5f6fa,
            ],
            0xececf1,
            0x121318,
        ),
    ];

    #[test]
    fn builtins_convert_to_their_legacy_colors() {
        for theme in AppTheme::ALL {
            let colors = BUILTIN_COLORS[*theme as usize];
            let (base, ansi, fg, bg) = LEGACY[*theme as usize];
            assert_eq!(colors.base, base, "base palette drifted for {}", theme.id());
            assert_eq!(colors.is_light, *theme == AppTheme::OneLight);
            let term = colors.roles.terminal;
            assert_eq!(term.ansi, ansi, "terminal ansi drifted for {}", theme.id());
            assert_eq!((term.foreground, term.background), (fg, bg));
            assert_eq!((term.selection, term.cursor), (base.accent, base.accent));
            // Chrome roles reproduce what the views drew from base colors.
            let r = colors.roles;
            assert_eq!(r.title_bar, base.surface);
            assert_eq!(r.status_bar, base.surface);
            assert_eq!(r.tab_active, base.editor_dark);
            assert_eq!(r.tab_inactive, base.surface);
            assert_eq!(r.border_focused, base.accent);
        }
    }

    #[test]
    fn all_builtin_theme_configs_deserialize() {
        for theme in AppTheme::ALL {
            let cfg: ThemeConfig = serde_json::from_str(theme.config_json())
                .unwrap_or_else(|e| panic!("failed to parse theme {}: {e}", theme.id()));
            assert_eq!(AppTheme::from_id(theme.id()), *theme);
            let highlight = cfg
                .highlight
                .unwrap_or_else(|| panic!("theme {} missing highlight table", theme.id()));
            let syntax = serde_json::to_value(&highlight.syntax).unwrap();
            let defined = syntax
                .as_object()
                .unwrap()
                .values()
                .filter(|v| !v.is_null())
                .count();
            assert_eq!(defined, 41, "theme {} lost syntax tokens", theme.id());
        }
    }

    #[test]
    fn status_signals_stay_readable_and_keep_their_hue() {
        let green: Hsla = rgb(0x3fb950).into();
        // A dark bar keeps the green untouched.
        assert_eq!(hsla_to_hex(signal_on(green, 0x161b22, 0xe6edf3)), 0x3fb950);
        // VS Code's blue bar (white text) and One Light's pale bar (dark
        // text): blended just far enough to read, still greener than gray.
        let one_light_green: Hsla = rgb(0x50a14f).into();
        for (color, bar, fg) in [
            (green, 0x007acc, 0xffffff),
            (one_light_green, 0xeaeaeb, 0x383a42),
        ] {
            let out = hsla_to_hex(signal_on(color, bar, fg));
            assert!(super::contrast(out, bar) >= 3.0, "{out:06x} on {bar:06x}");
            assert_ne!(out, fg, "fell all the way back to the bar text");
            let (r, g, b) = ((out >> 16) & 0xff, (out >> 8) & 0xff, out & 0xff);
            assert!(g > r && g > b, "{out:06x} lost its green");
        }
    }

    #[test]
    fn subtle_text_reads_on_every_builtin_background() {
        for theme in AppTheme::ALL {
            let colors = BUILTIN_COLORS[*theme as usize];
            let p = colors.base;
            for bg in [p.bg, p.surface, p.editor_dark] {
                let ratio = super::contrast(colors.text_subtle, bg);
                assert!(ratio >= 4.5, "{}: subtle text {ratio:.2}:1", theme.id());
            }
            // It stays dimmer than muted text, so the hierarchy survives.
            assert!(
                super::contrast(colors.text_subtle, p.surface)
                    <= super::contrast(p.text_muted, p.surface)
            );
        }
        // One Dark's placeholder is too faint on its sidebar, so it moves.
        let one_dark = BUILTIN_COLORS[AppTheme::OneDark as usize];
        assert!(super::contrast(one_dark.base.text_placeholder, one_dark.base.surface) < 4.5);
        assert_ne!(one_dark.text_subtle, one_dark.base.text_placeholder);
    }

    #[test]
    fn derived_terminal_palettes_have_distinct_fg_bg() {
        let dark: Palette = LEGACY[AppTheme::OneDark as usize].0;
        let dark_custom: TerminalPalette = terminal_palette_for_custom(dark);
        assert_eq!(dark_custom.background, dark.editor_dark);
        assert_eq!(dark_custom.foreground, dark.text);
        assert_ne!(dark_custom.ansi[1], dark_custom.ansi[9]);

        let light: Palette = LEGACY[AppTheme::OneLight as usize].0;
        let light_custom = terminal_palette_for_custom(light);
        assert_eq!(light_custom.background, light.editor_dark);
        assert_eq!(light_custom.foreground, light.text);
        assert_ne!(light_custom.ansi[0], light_custom.background);
    }

    #[test]
    fn dark_themes_have_lighter_hover_than_element() {
        let luma = |hex: u32| {
            let r = ((hex >> 16) & 0xff) as f32;
            let g = ((hex >> 8) & 0xff) as f32;
            let b = (hex & 0xff) as f32;
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        for theme in [
            AppTheme::OneDark,
            AppTheme::TokyoNight,
            AppTheme::CatppuccinMocha,
            AppTheme::HermesObsidian,
        ] {
            let p = BUILTIN_COLORS[theme as usize].base;
            assert!(
                luma(p.element_hover) > luma(p.element),
                "dark theme {} element_hover should be lighter than element",
                theme.id()
            );
        }
    }
}
