//! Desktop-mirror 5-theme live GPUI palette for VelumCode Mobile.
//!
//! Mirrors Desktop `app/src/palette.rs` (`HermesObsidian`, `OneDark`,
//! `TokyoNight`, `CatppuccinMocha`, `OneLight`) with an `AtomicUsize` live
//! switcher so tapping any theme in Settings repaints every surface immediately.
use gpui::{rgb, rgba, Hsla};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppTheme {
    HermesObsidian = 0,
    OneDark = 1,
    TokyoNight = 2,
    CatppuccinMocha = 3,
    OneLight = 4,
}

impl AppTheme {
    pub const ALL: &'static [AppTheme] = &[
        AppTheme::HermesObsidian,
        AppTheme::OneDark,
        AppTheme::TokyoNight,
        AppTheme::CatppuccinMocha,
        AppTheme::OneLight,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::HermesObsidian => "hermes-obsidian",
            Self::OneDark => "one-dark",
            Self::TokyoNight => "tokyo-night",
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::OneLight => "one-light",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "one-dark" => Self::OneDark,
            "tokyo-night" => Self::TokyoNight,
            "catppuccin-mocha" => Self::CatppuccinMocha,
            "one-light" => Self::OneLight,
            _ => Self::HermesObsidian,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::HermesObsidian => "Hermes Obsidian",
            Self::OneDark => "One Dark",
            Self::TokyoNight => "Tokyo Night",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::OneLight => "One Light",
        }
    }

    pub const fn is_dark(self) -> bool {
        !matches!(self, Self::OneLight)
    }

    /// Four preview swatches `[bg, surface, accent, green]` for the Settings picker.
    pub fn swatches(self) -> [Hsla; 4] {
        let p = palette_for(self);
        [
            rgb(p.bg).into(),
            rgb(p.surface).into(),
            rgb(p.accent).into(),
            rgb(p.green).into(),
        ]
    }
}

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    surface: u32,
    editor_dark: u32,
    elevated: u32,
    element: u32,
    element_hover: u32,
    element_selected: u32,
    border: u32,
    border_strong: u32,
    text: u32,
    text_muted: u32,
    text_subtle: u32,
    accent: u32,
    green: u32,
    red: u32,
    purple: u32,
    yellow: u32,
    blue: u32,
}

const HERMES_OBSIDIAN: Palette = Palette {
    bg: 0x121318,
    surface: 0x181a21,
    editor_dark: 0x0e0f14,
    elevated: 0x1e212b,
    element: 0x222530,
    element_hover: 0x2c3040,
    element_selected: 0x342c1d,
    border: 0x212430,
    border_strong: 0x2d3140,
    text: 0xececf1,
    text_muted: 0xa3a7b8,
    text_subtle: 0x74798e,
    accent: 0xe5a93c,
    green: 0x7ec48c,
    red: 0xe06c75,
    purple: 0xb892f0,
    yellow: 0xf0c068,
    blue: 0x74ade8,
};

const ONE_DARK: Palette = Palette {
    bg: 0x282c33,
    surface: 0x2f343e,
    editor_dark: 0x23272e,
    elevated: 0x353b46,
    element: 0x3b414d,
    element_hover: 0x434a58,
    element_selected: 0x454a56,
    border: 0x363c46,
    border_strong: 0x464b57,
    text: 0xdce0e5,
    text_muted: 0xa9afbc,
    text_subtle: 0x878a98,
    accent: 0x74ade8,
    green: 0xa1c181,
    red: 0xd07277,
    purple: 0xc678dd,
    yellow: 0xdec184,
    blue: 0x61afef,
};

const TOKYO_NIGHT: Palette = Palette {
    bg: 0x1a1b26,
    surface: 0x1f2335,
    editor_dark: 0x16161e,
    elevated: 0x24283b,
    element: 0x292e42,
    element_hover: 0x333952,
    element_selected: 0x364a82,
    border: 0x292e42,
    border_strong: 0x3b4261,
    text: 0xc0caf5,
    text_muted: 0x9aa5ce,
    text_subtle: 0x737aa2,
    accent: 0x7aa2f7,
    green: 0x9ece6a,
    red: 0xf7768e,
    purple: 0xbb9af7,
    yellow: 0xe0af68,
    blue: 0x7dcfff,
};

const CATPPUCCIN_MOCHA: Palette = Palette {
    bg: 0x1e1e2e,
    surface: 0x181825,
    editor_dark: 0x11111b,
    elevated: 0x262638,
    element: 0x313244,
    element_hover: 0x3b3d52,
    element_selected: 0x45475a,
    border: 0x313244,
    border_strong: 0x45475a,
    text: 0xcdd6f4,
    text_muted: 0xa6adc8,
    text_subtle: 0x7f849c,
    accent: 0x89b4fa,
    green: 0xa6e3a1,
    red: 0xf38ba8,
    purple: 0xf5c2e7,
    yellow: 0xf9e2af,
    blue: 0x74c7ec,
};

const ONE_LIGHT: Palette = Palette {
    bg: 0xfafafa,
    surface: 0xf0f0f1,
    editor_dark: 0xffffff,
    elevated: 0xffffff,
    element: 0xe2e2e4,
    element_hover: 0xe5e5e6,
    element_selected: 0xd6e2fb,
    border: 0xdbdbdc,
    border_strong: 0xc5c5c7,
    text: 0x383a42,
    text_muted: 0x696c77,
    text_subtle: 0x7c7f8a,
    accent: 0x4078f2,
    green: 0x50a14f,
    red: 0xe45649,
    purple: 0xa626a4,
    yellow: 0xc18401,
    blue: 0x0184bc,
};

static ACTIVE_THEME: AtomicUsize = AtomicUsize::new(AppTheme::HermesObsidian as usize);

const fn palette_for(theme: AppTheme) -> &'static Palette {
    match theme {
        AppTheme::HermesObsidian => &HERMES_OBSIDIAN,
        AppTheme::OneDark => &ONE_DARK,
        AppTheme::TokyoNight => &TOKYO_NIGHT,
        AppTheme::CatppuccinMocha => &CATPPUCCIN_MOCHA,
        AppTheme::OneLight => &ONE_LIGHT,
    }
}

pub fn current() -> AppTheme {
    match ACTIVE_THEME.load(Ordering::Relaxed) {
        1 => AppTheme::OneDark,
        2 => AppTheme::TokyoNight,
        3 => AppTheme::CatppuccinMocha,
        4 => AppTheme::OneLight,
        _ => AppTheme::HermesObsidian,
    }
}

pub fn set(theme: AppTheme) {
    ACTIVE_THEME.store(theme as usize, Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    current().is_dark()
}

fn pal() -> &'static Palette {
    palette_for(current())
}

fn tint(hex: u32, dark_alpha: u32, light_alpha: u32) -> Hsla {
    let alpha = if is_dark() { dark_alpha } else { light_alpha };
    rgba((hex << 8) | (alpha & 0xff)).into()
}

pub fn bg() -> Hsla {
    rgb(pal().bg).into()
}

pub fn surface() -> Hsla {
    rgb(pal().surface).into()
}

pub fn editor_dark() -> Hsla {
    rgb(pal().editor_dark).into()
}

pub fn elevated() -> Hsla {
    rgb(pal().elevated).into()
}

pub fn element() -> Hsla {
    rgb(pal().element).into()
}

pub fn element_hover() -> Hsla {
    rgb(pal().element_hover).into()
}

pub fn element_selected() -> Hsla {
    rgb(pal().element_selected).into()
}

pub fn border() -> Hsla {
    rgb(pal().border).into()
}

pub fn border_strong() -> Hsla {
    rgb(pal().border_strong).into()
}

pub fn text() -> Hsla {
    rgb(pal().text).into()
}

pub fn text_muted() -> Hsla {
    rgb(pal().text_muted).into()
}

pub fn text_subtle() -> Hsla {
    rgb(pal().text_subtle).into()
}

pub fn accent() -> Hsla {
    rgb(pal().accent).into()
}

pub fn accent_soft() -> Hsla {
    tint(pal().accent, 0x28, 0x20)
}

pub fn green() -> Hsla {
    rgb(pal().green).into()
}

pub fn green_tint() -> Hsla {
    tint(pal().green, 0x22, 0x1c)
}

pub fn red() -> Hsla {
    rgb(pal().red).into()
}

pub fn red_tint() -> Hsla {
    tint(pal().red, 0x22, 0x1c)
}

pub fn purple() -> Hsla {
    rgb(pal().purple).into()
}

pub fn purple_tint() -> Hsla {
    tint(pal().purple, 0x24, 0x1c)
}

pub fn yellow() -> Hsla {
    rgb(pal().yellow).into()
}

pub fn yellow_tint() -> Hsla {
    tint(pal().yellow, 0x24, 0x1c)
}

pub fn blue() -> Hsla {
    rgb(pal().blue).into()
}

pub fn blue_tint() -> Hsla {
    tint(pal().blue, 0x24, 0x1c)
}

/// Picks crisp readable foreground text (deep obsidian vs near-white) on top of
/// any accent/badge fill color across dark and light themes.
pub fn contrast_fg(bg_color: Hsla) -> Hsla {
    let c = bg_color.to_rgb();
    let luma = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    if luma > 0.52 {
        rgb(0x10131a).into()
    } else {
        rgb(0xf6f8fc).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_themes_round_trip_ids_and_dark_mode() {
        for &t in AppTheme::ALL {
            assert_eq!(AppTheme::from_id(t.id()), t);
            assert!(!t.label().is_empty());
            assert_eq!(t.is_dark(), t != AppTheme::OneLight);
            assert_eq!(t.swatches().len(), 4);
        }
        assert_eq!(AppTheme::from_id("unknown-theme"), AppTheme::HermesObsidian);
    }

    #[test]
    fn live_theme_switch_updates_palette() {
        let prev = current();
        set(AppTheme::TokyoNight);
        assert_eq!(current(), AppTheme::TokyoNight);
        assert!(is_dark());
        assert_eq!(bg(), rgb(0x1a1b26).into());

        set(AppTheme::OneLight);
        assert_eq!(current(), AppTheme::OneLight);
        assert!(!is_dark());
        assert_eq!(bg(), rgb(0xfafafa).into());

        set(prev);
    }

    #[test]
    fn contrast_fg_picks_dark_text_on_bright_accent_and_light_on_deep_bg() {
        let bright: Hsla = rgb(0xe5a93c).into();
        let dark: Hsla = rgb(0x121318).into();
        assert_eq!(contrast_fg(bright), rgb(0x10131a).into());
        assert_eq!(contrast_fg(dark), rgb(0xf6f8fc).into());
    }
}
