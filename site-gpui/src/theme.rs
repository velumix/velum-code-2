//! Maps VelumCode 2.0's 5 built-in themes directly onto Ely's `Theme` / `Palette`
//! so every Ely component (`Button`, `Card`, `SegmentedControl`, `SearchInput`,
//! `BarChart`, `ToolCallCard`, `FileChangeCard`, `CodeBlock`, `ThinkingBlock`, ...)
//! switches seamlessly at GPU frame rate with zero raw hex values in view code.
use ely_core::theme::{Mode, Palette, Theme};
use gpui::{App, Hsla, rgb, rgba};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeId {
    HermesObsidian,
    OneDark,
    OneLight,
    TokyoNight,
    CatppuccinMocha,
}

impl ThemeId {
    pub const ALL: &'static [Self] = &[
        Self::HermesObsidian,
        Self::OneDark,
        Self::OneLight,
        Self::TokyoNight,
        Self::CatppuccinMocha,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::HermesObsidian => "hermes-obsidian",
            Self::OneDark => "one-dark",
            Self::OneLight => "one-light",
            Self::TokyoNight => "tokyo-night",
            Self::CatppuccinMocha => "catppuccin-mocha",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.id() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::HermesObsidian => "Obsidian",
            Self::OneDark => "One Dark",
            Self::OneLight => "Light",
            Self::TokyoNight => "Tokyo",
            Self::CatppuccinMocha => "Mocha",
        }
    }

    pub fn full_label(self) -> &'static str {
        match self {
            Self::HermesObsidian => "Hermes Obsidian",
            Self::OneDark => "One Dark",
            Self::OneLight => "One Light",
            Self::TokyoNight => "Tokyo Night",
            Self::CatppuccinMocha => "Catppuccin Mocha",
        }
    }

    pub fn mode(self) -> Mode {
        match self {
            Self::OneLight => Mode::Light,
            _ => Mode::Dark,
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn palette(self) -> Palette {
        let mut p = match self.mode() {
            Mode::Light => Palette::light(false),
            Mode::Dark => Palette::dark(false),
        };
        let c = |hex: u32| -> Hsla { rgb(hex).into() };
        match self {
            Self::HermesObsidian => {
                p.bg = c(0x121318);
                p.surface = c(0x181a21);
                p.sunken = c(0x0e0f14);
                p.overlay = c(0x1d2029);
                p.hover = c(0x222530);
                p.active = c(0x2c3040);
                p.border = c(0x242836);
                p.border_strong = c(0x34394c);
                p.fg = c(0xececf1);
                p.fg_muted = c(0xadb1c2);
                p.fg_subtle = c(0x9297ad);
                p.accent = c(0xe5a93c);
                p.accent_hover = c(0xf0bc58);
                p.on_accent = c(0x121318);
                p.focus = c(0xe5a93c);
                p.link = c(0xf0bc58);
                p.selection = rgba(0xe5a93c3d).into();
                p.success = c(0x7ec48c);
                p.warning = c(0xf0c068);
                p.danger = c(0xe06c75);
                p.info = c(0x74ade8);
                p.success_subtle = c(0x19291e);
                p.warning_subtle = c(0x2d2415);
                p.danger_subtle = c(0x2e191c);
                p.info_subtle = c(0x192330);
                p.chart[0] = c(0x7ec48c);
                p.chart[1] = c(0xe06c75);
                p.chart[2] = c(0xe5a93c);
                p.chart[3] = c(0x74ade8);
                p.chart[4] = c(0xb892f0);
                p.chart[5] = c(0x68c7c1);
            }
            Self::OneDark => {
                p.bg = c(0x282c33);
                p.surface = c(0x2f343e);
                p.sunken = c(0x23272e);
                p.overlay = c(0x353b46);
                p.hover = c(0x3b414d);
                p.active = c(0x434a58);
                p.border = c(0x363c46);
                p.border_strong = c(0x464b57);
                p.fg = c(0xdce0e5);
                p.fg_muted = c(0xb3b9c6);
                p.fg_subtle = c(0x989fae);
                p.accent = c(0x74ade8);
                p.accent_hover = c(0x8bc0f4);
                p.on_accent = c(0x1a1e24);
                p.focus = c(0x74ade8);
                p.link = c(0x74ade8);
                p.selection = rgba(0x74ade83d).into();
                p.success = c(0xa1c181);
                p.warning = c(0xdec184);
                p.danger = c(0xd07277);
                p.info = c(0x74ade8);
                p.chart[0] = c(0xa1c181);
                p.chart[1] = c(0xd07277);
                p.chart[2] = c(0x74ade8);
                p.chart[3] = c(0xc678dd);
            }
            Self::OneLight => {
                p.bg = c(0xfafafa);
                p.surface = c(0xffffff);
                p.sunken = c(0xf0f1f4);
                p.overlay = c(0xffffff);
                p.hover = c(0xeaecef);
                p.active = c(0xdde1e8);
                p.border = c(0xd8d9de);
                p.border_strong = c(0xbec1ca);
                p.fg = c(0x282a30);
                p.fg_muted = c(0x5b5f6b);
                p.fg_subtle = c(0x696d7a);
                p.accent = c(0x386ce5);
                p.accent_hover = c(0x2b5bd1);
                p.on_accent = c(0xffffff);
                p.focus = c(0x386ce5);
                p.link = c(0x2b5bd1);
                p.selection = rgba(0x386ce52e).into();
                p.success = c(0x33823d);
                p.warning = c(0xa86b00);
                p.danger = c(0xc93b32);
                p.info = c(0x386ce5);
                p.chart[0] = c(0x33823d);
                p.chart[1] = c(0xc93b32);
                p.chart[2] = c(0x386ce5);
                p.chart[3] = c(0x8c2a9b);
            }
            Self::TokyoNight => {
                p.bg = c(0x1a1b26);
                p.surface = c(0x1f2335);
                p.sunken = c(0x16161e);
                p.overlay = c(0x24283b);
                p.hover = c(0x292e42);
                p.active = c(0x333952);
                p.border = c(0x292e42);
                p.border_strong = c(0x3b4261);
                p.fg = c(0xc0caf5);
                p.fg_muted = c(0x9aa5ce);
                p.fg_subtle = c(0x7c85ab);
                p.accent = c(0x7aa2f7);
                p.accent_hover = c(0x8db6ff);
                p.on_accent = c(0x16161e);
                p.focus = c(0x7aa2f7);
                p.link = c(0x7dcfff);
                p.selection = rgba(0x7aa2f73d).into();
                p.success = c(0x9ece6a);
                p.warning = c(0xe0af68);
                p.danger = c(0xf7768e);
                p.info = c(0x7dcfff);
                p.chart[0] = c(0x9ece6a);
                p.chart[1] = c(0xf7768e);
                p.chart[2] = c(0x7aa2f7);
                p.chart[3] = c(0xbb9af7);
            }
            Self::CatppuccinMocha => {
                p.bg = c(0x1e1e2e);
                p.surface = c(0x242437);
                p.sunken = c(0x181825);
                p.overlay = c(0x2a2b3f);
                p.hover = c(0x313244);
                p.active = c(0x3b3d52);
                p.border = c(0x313244);
                p.border_strong = c(0x45475a);
                p.fg = c(0xcdd6f4);
                p.fg_muted = c(0xa6adc8);
                p.fg_subtle = c(0x888da6);
                p.accent = c(0x89b4fa);
                p.accent_hover = c(0xa3c5ff);
                p.on_accent = c(0x181825);
                p.focus = c(0x89b4fa);
                p.link = c(0x89dceb);
                p.selection = rgba(0x89b4fa3d).into();
                p.success = c(0xa6e3a1);
                p.warning = c(0xf9e2af);
                p.danger = c(0xf38ba8);
                p.info = c(0x89dceb);
                p.chart[0] = c(0xa6e3a1);
                p.chart[1] = c(0xf38ba8);
                p.chart[2] = c(0x89b4fa);
                p.chart[3] = c(0xcba6f7);
            }
        }
        p
    }
}

/// Applies one of VelumCode 2.0's 5 built-in palettes onto Ely's global `Theme`.
pub fn apply_theme(theme: ThemeId, cx: &mut App) {
    let mode = theme.mode();
    Theme::set_palette(mode, Some(theme.palette()), cx);
    Theme::set_mode_now(mode, cx);
}

#[cfg(target_family = "wasm")]
pub fn load_saved_theme() -> ThemeId {
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .and_then(|s| s.get_item("velum-gpui-site-theme").ok().flatten())
        .and_then(|id| ThemeId::from_id(&id))
        .unwrap_or(ThemeId::HermesObsidian)
}

#[cfg(not(target_family = "wasm"))]
pub fn load_saved_theme() -> ThemeId {
    ThemeId::HermesObsidian
}

#[cfg(target_family = "wasm")]
pub fn save_theme(theme: ThemeId) {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.set_item("velum-gpui-site-theme", theme.id());
    }
}

#[cfg(not(target_family = "wasm"))]
pub fn save_theme(_theme: ThemeId) {}

#[cfg(test)]
mod tests {
    use super::ThemeId;

    #[test]
    fn cycles_and_roundtrips_all_five_themes() {
        let mut cur = ThemeId::HermesObsidian;
        for expected in ThemeId::ALL {
            assert_eq!(cur, *expected);
            assert_eq!(ThemeId::from_id(cur.id()), Some(cur));
            let _ = cur.palette();
            cur = cur.next();
        }
        assert_eq!(cur, ThemeId::HermesObsidian);
    }
}
