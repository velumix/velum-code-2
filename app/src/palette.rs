//! Dynamic workspace color palette + built-in themes (One Dark, One Light,
//! Tokyo Night, Catppuccin Mocha). Chrome reads these directly so live theme
//! switching updates every dock, toolbar, modal, and editor highlight together.
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    RwLock,
};

use gpui::{rgb, Hsla};
use gpui_component::ThemeMode;

const ONE_DARK_JSON: &str = include_str!("../assets/one-dark.json");
const ONE_LIGHT_JSON: &str = include_str!("../assets/one-light.json");
const TOKYO_NIGHT_JSON: &str = include_str!("../assets/tokyo-night.json");
const CATPPUCCIN_MOCHA_JSON: &str = include_str!("../assets/catppuccin-mocha.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppTheme {
    OneDark = 0,
    OneLight = 1,
    TokyoNight = 2,
    CatppuccinMocha = 3,
}

impl AppTheme {
    pub const ALL: &'static [AppTheme] = &[
        AppTheme::OneDark,
        AppTheme::OneLight,
        AppTheme::TokyoNight,
        AppTheme::CatppuccinMocha,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::OneDark => "one-dark",
            Self::OneLight => "one-light",
            Self::TokyoNight => "tokyo-night",
            Self::CatppuccinMocha => "catppuccin-mocha",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id {
            "one-light" => Self::OneLight,
            "tokyo-night" => Self::TokyoNight,
            "catppuccin-mocha" => Self::CatppuccinMocha,
            _ => Self::OneDark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OneDark => "One Dark",
            Self::OneLight => "One Light",
            Self::TokyoNight => "Tokyo Night",
            Self::CatppuccinMocha => "Catppuccin Mocha",
        }
    }

    pub fn mode(self) -> ThemeMode {
        match self {
            Self::OneLight => ThemeMode::Light,
            _ => ThemeMode::Dark,
        }
    }

    pub fn json(self) -> &'static str {
        match self {
            Self::OneDark => ONE_DARK_JSON,
            Self::OneLight => ONE_LIGHT_JSON,
            Self::TokyoNight => TOKYO_NIGHT_JSON,
            Self::CatppuccinMocha => CATPPUCCIN_MOCHA_JSON,
        }
    }
}

#[derive(Clone, Copy, Debug)]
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

const PALETTES: [Palette; 4] = [
    // One Dark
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
        purple: 0xb477cf,
        red: 0xd07277,
        yellow: 0xdec184,
    },
    // One Light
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
    // Tokyo Night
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
    // Catppuccin Mocha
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
        purple: 0xcba6f7,
        red: 0xf38ba8,
        yellow: 0xf9e2af,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalPalette {
    pub ansi: [u32; 16],
    pub foreground: u32,
    pub background: u32,
    pub selection: u32,
    pub cursor: u32,
}

const TERMINAL_PALETTES: [TerminalPalette; 4] = [
    // One Dark
    TerminalPalette {
        ansi: [
            0x282c33, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdcdfe4,
            0x636d83, 0xea858b, 0xaad581, 0xffd885, 0x85c1ff, 0xd398eb, 0x6ed5de, 0xfafafa,
        ],
        foreground: 0xdcdfe4,
        background: 0x282c33,
        selection: 0x74ade8,
        cursor: 0x74ade8,
    },
    // One Light
    TerminalPalette {
        ansi: [
            0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0xa0a1a7,
            0x4f525e, 0xe06c75, 0x5ea85d, 0xd19a66, 0x528bff, 0xc678dd, 0x1b9cd2, 0x1e1e1e,
        ],
        foreground: 0x383a42,
        background: 0xfafafa,
        selection: 0x4078f2,
        cursor: 0x4078f2,
    },
    // Tokyo Night
    TerminalPalette {
        ansi: [
            0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xff899d, 0xb2df7c, 0xf0c078, 0x8db6ff, 0xcaabff, 0x96d9ff, 0xc0caf5,
        ],
        foreground: 0xc0caf5,
        background: 0x1a1b26,
        selection: 0x7aa2f7,
        cursor: 0x7aa2f7,
    },
    // Catppuccin Mocha
    TerminalPalette {
        ansi: [
            0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
            0x585b70, 0xf6a1b8, 0xb9ebb5, 0xfcebc2, 0xa2c5fc, 0xf8d2ee, 0xaae9de, 0xcdd6f4,
        ],
        foreground: 0xcdd6f4,
        background: 0x1e1e2e,
        selection: 0x89b4fa,
        cursor: 0x89b4fa,
    },
];

fn is_light_color(hex: u32) -> bool {
    let r = (hex >> 16) & 0xff;
    let g = (hex >> 8) & 0xff;
    let b = hex & 0xff;
    (299 * r + 587 * g + 114 * b) > 140_000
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

pub fn terminal_palette() -> TerminalPalette {
    if let Ok(guard) = CUSTOM_PALETTE.read() {
        if let Some(custom) = *guard {
            return terminal_palette_for_custom(custom);
        }
    }
    TERMINAL_PALETTES[active() as usize]
}

static ACTIVE_THEME: AtomicUsize = AtomicUsize::new(AppTheme::OneDark as usize);
static CUSTOM_PALETTE: RwLock<Option<Palette>> = RwLock::new(None);

pub fn set_active(theme: AppTheme) {
    if let Ok(mut guard) = CUSTOM_PALETTE.write() {
        *guard = None;
    }
    ACTIVE_THEME.store(theme as usize, Ordering::Relaxed);
}

pub fn set_custom_palette(palette: Option<Palette>) {
    if let Ok(mut guard) = CUSTOM_PALETTE.write() {
        *guard = palette;
    }
}

pub fn preview_swatches(theme: AppTheme) -> [u32; 4] {
    let p = PALETTES[theme as usize];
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

/// Returns `true` when the currently active palette (including custom themes) is dark.
pub fn is_dark() -> bool {
    if let Ok(guard) = CUSTOM_PALETTE.read() {
        if let Some(custom) = *guard {
            let bg = custom.bg;
            let r = ((bg >> 16) & 0xff) as f32;
            let g = ((bg >> 8) & 0xff) as f32;
            let b = (bg & 0xff) as f32;
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            return luma < 128.0;
        }
    }
    active().mode() == ThemeMode::Dark
}

fn current() -> Palette {
    if let Ok(guard) = CUSTOM_PALETTE.read() {
        if let Some(custom) = *guard {
            return custom;
        }
    }
    PALETTES[active() as usize]
}

pub fn bg() -> Hsla {
    rgb(current().bg).into()
}
pub fn surface() -> Hsla {
    rgb(current().surface).into()
}
pub fn editor_dark() -> Hsla {
    rgb(current().editor_dark).into()
}
pub fn element() -> Hsla {
    rgb(current().element).into()
}
pub fn element_hover() -> Hsla {
    rgb(current().element_hover).into()
}
pub fn element_selected() -> Hsla {
    rgb(current().element_selected).into()
}
pub fn border() -> Hsla {
    rgb(current().border).into()
}
pub fn border_strong() -> Hsla {
    rgb(current().border_strong).into()
}
pub fn text() -> Hsla {
    rgb(current().text).into()
}
pub fn text_muted() -> Hsla {
    rgb(current().text_muted).into()
}
pub fn text_placeholder() -> Hsla {
    rgb(current().text_placeholder).into()
}
pub fn accent() -> Hsla {
    rgb(current().accent).into()
}
pub fn green() -> Hsla {
    rgb(current().green).into()
}
pub fn purple() -> Hsla {
    rgb(current().purple).into()
}
pub fn red() -> Hsla {
    rgb(current().red).into()
}
pub fn yellow() -> Hsla {
    rgb(current().yellow).into()
}

#[cfg(test)]
mod tests {
    use gpui_component::ThemeConfig;

    use super::{terminal_palette_for_custom, AppTheme, PALETTES, TERMINAL_PALETTES};

    #[test]
    fn all_builtin_theme_jsons_deserialize() {
        for theme in AppTheme::ALL {
            let cfg: ThemeConfig = serde_json::from_str(theme.json())
                .unwrap_or_else(|e| panic!("failed to parse theme {}: {e}", theme.id()));
            assert_eq!(AppTheme::from_id(theme.id()), *theme);
            assert!(
                cfg.highlight.is_some(),
                "theme {} missing highlight table",
                theme.id()
            );
        }
    }

    #[test]
    fn builtin_and_custom_terminal_palettes_have_distinct_fg_bg() {
        for theme in AppTheme::ALL {
            let tp = TERMINAL_PALETTES[*theme as usize];
            assert_ne!(tp.foreground, tp.background);
            assert_ne!(tp.ansi[0], tp.ansi[15]);
        }
        let dark_custom = terminal_palette_for_custom(PALETTES[AppTheme::OneDark as usize]);
        assert_eq!(
            dark_custom.background,
            PALETTES[AppTheme::OneDark as usize].editor_dark
        );
        assert_eq!(
            dark_custom.foreground,
            PALETTES[AppTheme::OneDark as usize].text
        );
        assert_ne!(dark_custom.ansi[1], dark_custom.ansi[9]);

        let light_custom = terminal_palette_for_custom(PALETTES[AppTheme::OneLight as usize]);
        assert_eq!(
            light_custom.background,
            PALETTES[AppTheme::OneLight as usize].editor_dark
        );
        assert_eq!(
            light_custom.foreground,
            PALETTES[AppTheme::OneLight as usize].text
        );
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
        ] {
            let p = PALETTES[theme as usize];
            assert!(
                luma(p.element_hover) > luma(p.element),
                "dark theme {} element_hover should be lighter than element",
                theme.id()
            );
        }
    }
}
