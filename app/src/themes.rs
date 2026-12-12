//! Theme conversion: Zed theme families and VS Code color themes → Velum.
//!
//! Both formats resolve to the same shape: the 16 base colors in
//! [`Palette`], the named [`Roles`] (title bar, status bar, tabs, panels,
//! popovers, focus, diagnostics, git, terminal, …), and a
//! `gpui_component::ThemeConfig` JSON that carries the same colors into
//! gpui-component's own widgets. The built-in themes are Zed-format files run
//! through [`convert_zed_theme_family`] too, so there is one path for all.
//!
//! Role keys, Zed → VS Code:
//!
//! | Role | Zed | VS Code |
//! |---|---|---|
//! | title bar | `title_bar.background` | `titleBar.activeBackground` / `activeForeground` |
//! | status bar | `status_bar.background` | `statusBar.background` / `foreground` |
//! | activity bar | (panel) | `activityBar.*` |
//! | panel | `panel.background` | `sideBar.background` / `foreground` |
//! | elevated | `elevated_surface.background` | `editorWidget.background`, `quickInput.background`, `menu.background` |
//! | tabs | `tab_bar.background`, `tab.active_background`, `tab.inactive_background` | `editorGroupHeader.tabsBackground`, `tab.*` |
//! | focus | `border.focused` | `focusBorder` |
//! | text accent | `text.accent` | `textLink.foreground` |
//! | icons | `icon`, `icon.muted` | `icon.foreground` |
//! | button / badge | (accent) | `button.*`, `activityBarBadge.*`, `badge.*` |
//! | diagnostics | `error`, `warning`, `info`, `success`, `hint` | `editorError.foreground`, … |
//! | git | `created`, `modified`, `deleted`, `ignored` | `gitDecoration.*ResourceForeground` |
//! | cursor / selection | `players[0].cursor` / `.selection` | `editorCursor.foreground` / `editor.selectionBackground` |
//! | scrollbar | `scrollbar.thumb.*` | `scrollbarSlider.*` |
//! | terminal | `terminal.ansi.*`, `terminal.foreground/background` | `terminal.ansi*`, `terminal.foreground/background` |
use std::collections::HashMap;

use gpui_component::{ThemeConfig, ThemeMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::extensions::strip_jsonc;
use crate::palette::{readable_on, shift, Palette, Roles, TerminalPalette, ThemeColors};

/// Bumped when conversion changes, so installed extensions re-convert their
/// themes from disk on the next start (`extensions::load_installed`).
/// 2: named roles, alpha compositing, Zed border/status key order.
pub const THEME_SCHEMA: u32 = 3;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledTheme {
    pub id: String,
    pub name: String,
    pub is_light: bool,
    pub palette: Palette,
    /// Absent in registries written before roles existed; derived on read.
    #[serde(default)]
    pub roles: Option<Roles>,
    pub theme_config_json: String,
}

impl InstalledTheme {
    pub fn mode(&self) -> ThemeMode {
        if self.is_light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        }
    }

    pub fn colors(&self) -> ThemeColors {
        ThemeColors::new(
            self.palette,
            self.roles
                .unwrap_or_else(|| Roles::derive(&self.palette, self.is_light)),
            self.is_light,
        )
    }
}

// ---------------------------------------------------------------------------
// Color parsing and picking
// ---------------------------------------------------------------------------

fn rgb_u32(r: u8, g: u8, b: u8) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

fn fmt_hex(color: u32) -> String {
    format!("#{:06x}", color & 0x00ff_ffff)
}

fn fmt_hex_rgba(color: u32) -> String {
    format!("#{color:08x}")
}

/// Composites `(r, g, b, a)` over the opaque `under`.
fn blend_over(under: u32, (r, g, b, a): (u8, u8, u8, u8)) -> u32 {
    let a = a as u32;
    let ch = |top: u8, shift: u32| {
        let bottom = (under >> shift) & 0xff;
        (top as u32 * a + bottom * (255 - a) + 127) / 255
    };
    (ch(r, 16) << 16) | (ch(g, 8) << 8) | ch(b, 0)
}

fn str_at<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}

/// The first key holding an opaque-enough color. Used for the base palette,
/// where a translucent color would mean something different on each surface.
fn pick_opaque_color(map: &Map<String, Value>, keys: &[&str], min_alpha: u8) -> Option<u32> {
    keys.iter().find_map(|key| {
        let (r, g, b, a) = parse_hex_rgba(str_at(map, key)?)?;
        (a >= min_alpha).then(|| rgb_u32(r, g, b))
    })
}

/// The first key holding a color, composited over `under` (the surface the
/// role is drawn on). A fully transparent color yields `under`, which is what
/// the theme means by it ("show what is beneath").
fn pick_over(map: &Map<String, Value>, keys: &[&str], under: u32) -> Option<u32> {
    keys.iter()
        .find_map(|key| parse_hex_rgba(str_at(map, key)?))
        .map(|c| blend_over(under, c))
}

/// The first key holding a color, alpha kept, as `0xRRGGBBAA`.
fn pick_rgba(map: &Map<String, Value>, keys: &[&str]) -> Option<u32> {
    keys.iter()
        .find_map(|key| parse_hex_rgba(str_at(map, key)?))
        .map(|(r, g, b, a)| (rgb_u32(r, g, b) << 8) | a as u32)
}

/// Terminal colors from `key(name)` for the 16 ANSI names, falling back per
/// color to `fallback`.
fn pick_terminal(
    map: &Map<String, Value>,
    key: impl Fn(&str, bool) -> String,
    fallback: TerminalPalette,
    under: u32,
) -> [u32; 16] {
    const NAMES: [&str; 8] = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ];
    let mut ansi = fallback.ansi;
    for (ix, name) in NAMES.iter().enumerate() {
        for (bright, slot) in [(false, ix), (true, ix + 8)] {
            if let Some(c) = pick_over(map, &[&key(name, bright)], under) {
                ansi[slot] = c;
            }
        }
    }
    ansi
}

// ---------------------------------------------------------------------------
// gpui-component ThemeConfig
// ---------------------------------------------------------------------------

fn build_theme_config_json(
    name: &str,
    is_light: bool,
    pal: &Palette,
    roles: &Roles,
    mut syntax: Map<String, Value>,
) -> Option<String> {
    // Zed and TextMate name doc comments `comment.doc`; gpui-component's
    // field is `comment_doc`, so without this they fall back to `comment`.
    if let Some(doc) = syntax.remove("comment.doc") {
        syntax.entry("comment_doc").or_insert(doc);
    }
    let list_active_hex = format!("#{:06x}26", pal.accent);

    let mut colors = Map::new();
    for (k, v) in [
        ("background", fmt_hex(pal.bg)),
        ("foreground", fmt_hex(pal.text)),
        ("border", fmt_hex(pal.border)),
        ("input.border", fmt_hex(pal.border_strong)),
        ("ring", fmt_hex(roles.border_focused)),
        ("caret", fmt_hex(roles.cursor)),
        ("overlay", fmt_hex_rgba(roles.overlay_rgba)),
        ("muted.background", fmt_hex(pal.surface)),
        ("muted.foreground", fmt_hex(pal.text_muted)),
        ("accent.background", fmt_hex(pal.element_hover)),
        ("accent.foreground", fmt_hex(pal.text)),
        ("primary.background", fmt_hex(roles.button)),
        ("primary.foreground", fmt_hex(roles.button_fg)),
        ("primary.hover.background", fmt_hex(roles.button_hover)),
        (
            "primary.active.background",
            fmt_hex(shift(roles.button, if is_light { -24 } else { -14 })),
        ),
        ("secondary.background", fmt_hex(pal.surface)),
        ("secondary.foreground", fmt_hex(pal.text)),
        ("secondary.hover.background", fmt_hex(pal.element_hover)),
        ("secondary.active.background", fmt_hex(pal.element)),
        ("popover.background", fmt_hex(roles.elevated)),
        ("popover.foreground", fmt_hex(pal.text)),
        ("selection.background", fmt_hex_rgba(roles.selection_rgba)),
        ("sidebar.background", fmt_hex(roles.panel)),
        ("sidebar.foreground", fmt_hex(roles.panel_fg)),
        ("sidebar.border", fmt_hex(pal.border)),
        ("list.active.background", list_active_hex),
        ("list.active.border", fmt_hex(roles.border_focused)),
        ("list.hover.background", fmt_hex(pal.element_hover)),
        ("title_bar.background", fmt_hex(roles.title_bar)),
        ("title_bar.border", fmt_hex(pal.border)),
        ("status_bar.background", fmt_hex(roles.status_bar)),
        ("status_bar.border", fmt_hex(pal.border)),
        ("tab_bar.background", fmt_hex(roles.tab_bar)),
        ("tab.background", fmt_hex(roles.tab_inactive)),
        ("tab.foreground", fmt_hex(roles.tab_inactive_fg)),
        ("tab.active.background", fmt_hex(roles.tab_active)),
        ("tab.active.foreground", fmt_hex(roles.tab_active_fg)),
        ("scrollbar.background", "#00000000".to_owned()),
        (
            "scrollbar.thumb.background",
            fmt_hex_rgba(roles.scrollbar_thumb_rgba),
        ),
        (
            "scrollbar.thumb.hover.background",
            fmt_hex_rgba(roles.scrollbar_thumb_hover_rgba),
        ),
        ("link", fmt_hex(roles.text_accent)),
        ("link.hover", fmt_hex(shift(roles.text_accent, 18))),
        ("table.background", fmt_hex(pal.bg)),
        ("table.head.background", fmt_hex(pal.surface)),
        ("table.head.foreground", fmt_hex(pal.text_muted)),
        ("table.even.background", fmt_hex(pal.bg)),
        ("table.hover.background", fmt_hex(pal.element_hover)),
        ("table.row.border", fmt_hex(pal.border)),
        ("card.background", fmt_hex(pal.surface)),
        ("base.red", fmt_hex(pal.red)),
        ("base.green", fmt_hex(pal.green)),
        ("base.yellow", fmt_hex(pal.yellow)),
        ("base.magenta", fmt_hex(pal.purple)),
        ("base.blue", fmt_hex(roles.terminal.ansi[4])),
        ("base.cyan", fmt_hex(roles.terminal.ansi[6])),
    ] {
        colors.insert(k.to_owned(), Value::String(v));
    }

    let cfg = json!({
        "name": name,
        "mode": if is_light { "light" } else { "dark" },
        "radius": 6,
        "font.family": "Segoe UI",
        "font.size": 14,
        "mono_font.family": "Cascadia Mono",
        "mono_font.size": 13,
        "colors": Value::Object(colors),
        "highlight": {
            "editor.background": fmt_hex(pal.editor_dark),
            "editor.foreground": fmt_hex(pal.text),
            "editor.active_line.background": fmt_hex(roles.active_line),
            "editor.line_number": fmt_hex(roles.line_number),
            "editor.active_line_number": fmt_hex(roles.active_line_number),
            "error": fmt_hex(roles.error),
            "warning": fmt_hex(roles.warning),
            "info": fmt_hex(roles.info),
            "success": fmt_hex(roles.success),
            "hint": fmt_hex(roles.hint),
            "created": fmt_hex(roles.git_added),
            "modified": fmt_hex(roles.git_modified),
            "deleted": fmt_hex(roles.git_deleted),
            "syntax": Value::Object(syntax)
        }
    });
    let text = serde_json::to_string(&cfg).ok()?;
    // Validate strictly against gpui-component's ThemeConfig schema.
    serde_json::from_str::<ThemeConfig>(&text).ok()?;
    Some(text)
}

// ---------------------------------------------------------------------------
// Zed
// ---------------------------------------------------------------------------

/// Converts a Zed theme family JSON (`themes/*.json`) into one or more
/// `InstalledTheme` entries validated against `gpui_component::ThemeConfig`.
pub fn convert_zed_theme_family(ext_id: &str, raw: &str) -> Vec<InstalledTheme> {
    let cleaned = strip_jsonc(raw);
    let Ok(doc) = serde_json::from_str::<Value>(&cleaned) else {
        return Vec::new();
    };
    let Some(list) = doc.get("themes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in list.iter().take(12) {
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let is_light = entry
            .get("appearance")
            .and_then(Value::as_str)
            .is_some_and(|a| a.eq_ignore_ascii_case("light"));
        let Some(style) = entry.get("style").and_then(Value::as_object) else {
            continue;
        };
        let pal = zed_base_palette(style, is_light);
        let roles = zed_roles(style, &pal, is_light);
        let syntax = zed_syntax(style, &pal);
        if let Some(theme_config_json) =
            build_theme_config_json(name, is_light, &pal, &roles, syntax)
        {
            out.push(InstalledTheme {
                id: format!("{ext_id}::{name}"),
                name: name.to_owned(),
                is_light,
                palette: pal,
                roles: Some(roles),
                theme_config_json,
            });
        }
    }
    out
}

fn zed_base_palette(style: &Map<String, Value>, is_light: bool) -> Palette {
    let def_bg = if is_light { 0xfafafa } else { 0x282c33 };
    let def_editor = if is_light { 0xffffff } else { 0x23272e };
    let def_text = if is_light { 0x383a42 } else { 0xdce0e5 };

    let editor_dark = pick_opaque_color(
        style,
        &["editor.background", "surface.background", "background"],
        200,
    )
    .unwrap_or(def_editor);
    let bg = pick_opaque_color(
        style,
        &[
            "surface.background",
            "background",
            "elevated_surface.background",
            "editor.background",
        ],
        200,
    )
    .unwrap_or_else(|| shift(editor_dark, if is_light { -8 } else { 6 }));
    let surface = pick_opaque_color(
        style,
        &[
            "elevated_surface.background",
            "surface.background",
            "panel.background",
        ],
        200,
    )
    .unwrap_or_else(|| shift(bg, if is_light { -6 } else { 8 }));
    let element = pick_opaque_color(style, &["element.background"], 180)
        .unwrap_or_else(|| shift(surface, if is_light { -12 } else { 14 }));
    let element_hover = pick_opaque_color(style, &["element.hover", "ghost_element.hover"], 140)
        .unwrap_or_else(|| shift(surface, if is_light { -10 } else { 12 }));
    let element_selected = pick_opaque_color(style, &["element.selected", "element.active"], 160)
        .unwrap_or_else(|| shift(surface, if is_light { -18 } else { 22 }));
    // Zed's `border.variant` is the subtle divider (Velum's `border`); its
    // `border` is the stronger outline (Velum's `border_strong`).
    let border = pick_opaque_color(style, &["border.variant", "border"], 140)
        .unwrap_or_else(|| shift(surface, if is_light { -20 } else { 16 }));
    let border_strong = pick_opaque_color(style, &["border", "border.focused"], 140)
        .unwrap_or_else(|| shift(border, if is_light { -18 } else { 18 }));
    let text = pick_opaque_color(style, &["text", "editor.foreground"], 180).unwrap_or(def_text);
    let text_muted = pick_opaque_color(style, &["text.muted"], 140)
        .unwrap_or_else(|| shift(text, if is_light { 42 } else { -46 }));
    let text_placeholder = pick_opaque_color(style, &["text.placeholder", "text.disabled"], 100)
        .unwrap_or_else(|| shift(text_muted, if is_light { 26 } else { -30 }));
    let accent = pick_opaque_color(style, &["text.accent", "border.focused"], 160)
        .or_else(|| {
            style
                .get("accents")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .and_then(parse_hex_rgba)
                .map(|(r, g, b, _)| rgb_u32(r, g, b))
        })
        .unwrap_or(if is_light { 0x4078f2 } else { 0x74ade8 });
    // Status colors first: they are what the chrome uses green/red/yellow for.
    let green = pick_opaque_color(style, &["success", "created", "terminal.ansi.green"], 140)
        .unwrap_or(if is_light { 0x50a14f } else { 0xa1c181 });
    let purple = pick_opaque_color(style, &["terminal.ansi.magenta", "hint"], 140)
        .unwrap_or(if is_light { 0xa626a4 } else { 0xb477cf });
    let red = pick_opaque_color(style, &["error", "deleted", "terminal.ansi.red"], 140)
        .unwrap_or(if is_light { 0xe45649 } else { 0xd07277 });
    let yellow = pick_opaque_color(style, &["warning", "modified", "terminal.ansi.yellow"], 140)
        .unwrap_or(if is_light { 0xc18401 } else { 0xdec184 });

    Palette {
        bg: if bg == 0 { def_bg } else { bg },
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
    }
}

fn zed_roles(style: &Map<String, Value>, pal: &Palette, is_light: bool) -> Roles {
    let d = Roles::derive(pal, is_light);
    let over = |keys: &[&str], under: u32, fallback: u32| {
        pick_over(style, keys, under).unwrap_or(fallback)
    };
    let player = style
        .get("players")
        .and_then(Value::as_array)
        .and_then(|p| p.first())
        .and_then(Value::as_object);
    let player_color = |key: &str| player.and_then(|p| parse_hex_rgba(str_at(p, key)?));

    let panel = over(&["panel.background"], pal.surface, d.panel);
    let tab_bar = over(&["tab_bar.background"], pal.surface, d.tab_bar);
    let editor = pal.editor_dark;
    let cursor = player_color("cursor")
        .map(|c| blend_over(editor, c))
        .unwrap_or(d.cursor);
    let selection_rgba = player_color("selection")
        .map(|(r, g, b, a)| (rgb_u32(r, g, b) << 8) | a as u32)
        .unwrap_or(d.selection_rgba);

    let term_bg = over(&["terminal.background"], editor, d.terminal.background);
    let terminal = TerminalPalette {
        ansi: pick_terminal(
            style,
            |name, bright| {
                if bright {
                    format!("terminal.ansi.bright_{name}")
                } else {
                    format!("terminal.ansi.{name}")
                }
            },
            d.terminal,
            term_bg,
        ),
        foreground: over(&["terminal.foreground"], term_bg, d.terminal.foreground),
        background: term_bg,
        selection: d.terminal.selection,
        cursor,
    };

    Roles {
        title_bar: over(&["title_bar.background"], pal.surface, d.title_bar),
        status_bar: over(&["status_bar.background"], pal.surface, d.status_bar),
        // Zed has no activity bar; its dock buttons sit on the panel color.
        activity_bar: panel,
        panel,
        elevated: over(&["elevated_surface.background"], pal.surface, d.elevated),
        tab_bar,
        tab_active: over(&["tab.active_background"], tab_bar, d.tab_active),
        tab_inactive: over(&["tab.inactive_background"], tab_bar, d.tab_inactive),
        border_focused: over(&["border.focused"], pal.surface, d.border_focused),
        text_accent: over(&["text.accent"], pal.surface, d.text_accent),
        icon: over(&["icon"], pal.surface, d.icon),
        icon_muted: over(&["icon.muted"], pal.surface, d.icon_muted),
        error: over(&["error"], editor, d.error),
        warning: over(&["warning"], editor, d.warning),
        info: over(&["info"], editor, d.info),
        success: over(&["success"], editor, d.success),
        hint: over(&["hint"], editor, d.hint),
        git_added: over(&["created"], editor, d.git_added),
        git_modified: over(&["modified"], editor, d.git_modified),
        git_deleted: over(&["deleted"], editor, d.git_deleted),
        git_ignored: over(&["ignored"], editor, d.git_ignored),
        line_number: over(&["editor.line_number"], editor, d.line_number),
        active_line_number: over(&["editor.active_line_number"], editor, d.active_line_number),
        active_line: over(&["editor.active_line.background"], editor, d.active_line),
        cursor,
        selection_rgba,
        scrollbar_thumb_rgba: pick_rgba(style, &["scrollbar.thumb.background"])
            .unwrap_or(d.scrollbar_thumb_rgba),
        scrollbar_thumb_hover_rgba: pick_rgba(style, &["scrollbar.thumb.hover_background"])
            .unwrap_or(d.scrollbar_thumb_hover_rgba),
        terminal,
        ..d
    }
}

fn zed_syntax(style: &Map<String, Value>, pal: &Palette) -> Map<String, Value> {
    let mut syntax = Map::new();
    if let Some(raw_syntax) = style.get("syntax").and_then(Value::as_object) {
        for (token, val) in raw_syntax {
            let Some(obj) = val.as_object() else {
                continue;
            };
            let mut clean_tok = Map::new();
            if let Some(color_str) = obj.get("color").and_then(Value::as_str) {
                if let Some((r, g, b, _)) = parse_hex_rgba(color_str) {
                    clean_tok.insert("color".into(), Value::String(fmt_hex(rgb_u32(r, g, b))));
                }
            }
            if let Some(fs) = obj.get("font_style").and_then(Value::as_str) {
                if matches!(fs, "italic" | "normal" | "oblique") {
                    clean_tok.insert("font_style".into(), Value::String(fs.to_owned()));
                }
            }
            if let Some(fw) = obj.get("font_weight").and_then(Value::as_u64) {
                clean_tok.insert("font_weight".into(), Value::Number(fw.into()));
            }
            if !clean_tok.is_empty() {
                syntax.insert(token.clone(), Value::Object(clean_tok));
            }
        }
    }
    if syntax.is_empty() {
        populate_fallback_syntax(&mut syntax, pal);
    }
    syntax
}

// ---------------------------------------------------------------------------
// VS Code
// ---------------------------------------------------------------------------

/// Converts a VS Code JSON/JSONC color theme file into an `InstalledTheme`.
pub fn convert_vscode_theme(
    ext_id: &str,
    label: &str,
    ui_theme: &str,
    raw: &str,
) -> Option<InstalledTheme> {
    let cleaned = strip_jsonc(raw);
    let doc: Value = serde_json::from_str(&cleaned).ok()?;
    let colors = doc
        .get("colors")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let is_light = ui_theme.eq_ignore_ascii_case("vs")
        || ui_theme.eq_ignore_ascii_case("hc-light")
        || doc
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("light"));

    let pal = vscode_base_palette(&colors, is_light);
    let roles = vscode_roles(&colors, &pal, is_light);
    let syntax = vscode_syntax(&doc, &pal);
    let theme_config_json = build_theme_config_json(label, is_light, &pal, &roles, syntax)?;
    Some(InstalledTheme {
        id: format!("{ext_id}::{label}"),
        name: label.to_owned(),
        is_light,
        palette: pal,
        roles: Some(roles),
        theme_config_json,
    })
}

fn vscode_base_palette(colors: &Map<String, Value>, is_light: bool) -> Palette {
    let def_editor = if is_light { 0xffffff } else { 0x1e1e1e };
    let def_text = if is_light { 0x333333 } else { 0xd4d4d4 };

    let editor_dark = pick_opaque_color(colors, &["editor.background"], 180).unwrap_or(def_editor);
    let bg = pick_opaque_color(
        colors,
        &[
            "sideBar.background",
            "editorGroupHeader.tabsBackground",
            "editor.background",
        ],
        180,
    )
    .unwrap_or_else(|| shift(editor_dark, if is_light { -6 } else { 8 }));
    // Not `activityBar.background`: that is the activity bar's own role now,
    // and VS Code's light themes keep it dark beside a light sidebar.
    let surface = pick_opaque_color(
        colors,
        &[
            "sideBar.background",
            "editorWidget.background",
            "titleBar.activeBackground",
        ],
        180,
    )
    .unwrap_or_else(|| shift(bg, if is_light { -8 } else { 6 }));
    let element = pick_opaque_color(colors, &["input.background", "dropdown.background"], 160)
        .unwrap_or_else(|| shift(surface, if is_light { -12 } else { 14 }));
    let element_hover = pick_opaque_color(
        colors,
        &["list.hoverBackground", "toolbar.hoverBackground"],
        120,
    )
    .unwrap_or_else(|| shift(surface, if is_light { -10 } else { 12 }));
    let element_selected = pick_opaque_color(
        colors,
        &[
            "list.activeSelectionBackground",
            "editor.selectionBackground",
        ],
        120,
    )
    .unwrap_or_else(|| shift(surface, if is_light { -18 } else { 22 }));
    let border = pick_opaque_color(
        colors,
        &[
            "sideBar.border",
            "panel.border",
            "editorGroup.border",
            "tab.border",
        ],
        120,
    )
    .unwrap_or_else(|| shift(surface, if is_light { -20 } else { 16 }));
    let border_strong = pick_opaque_color(colors, &["input.border", "focusBorder"], 120)
        .unwrap_or_else(|| shift(border, if is_light { -18 } else { 18 }));
    let text =
        pick_opaque_color(colors, &["editor.foreground", "foreground"], 180).unwrap_or(def_text);
    let text_muted = pick_opaque_color(
        colors,
        &[
            "descriptionForeground",
            "sideBar.foreground",
            "tab.inactiveForeground",
        ],
        140,
    )
    .unwrap_or_else(|| shift(text, if is_light { 42 } else { -46 }));
    // Not `editorLineNumber.foreground`: line numbers have their own role,
    // and themes tint them (VS Code's Light+ uses teal), which would tint
    // every hint and caption.
    let text_placeholder = pick_opaque_color(colors, &["input.placeholderForeground"], 100)
        .unwrap_or_else(|| shift(text_muted, if is_light { 26 } else { -30 }));
    let accent = pick_opaque_color(
        colors,
        &[
            "focusBorder",
            "button.background",
            "textLink.foreground",
            "activityBarBadge.background",
        ],
        160,
    )
    .unwrap_or(if is_light { 0x4078f2 } else { 0x74ade8 });
    let green = pick_opaque_color(
        colors,
        &[
            "terminal.ansiGreen",
            "gitDecoration.addedResourceForeground",
        ],
        140,
    )
    .unwrap_or(if is_light { 0x50a14f } else { 0xa1c181 });
    let purple = pick_opaque_color(colors, &["terminal.ansiMagenta"], 140).unwrap_or(if is_light {
        0xa626a4
    } else {
        0xb477cf
    });
    let red = pick_opaque_color(
        colors,
        &[
            "terminal.ansiRed",
            "errorForeground",
            "editorError.foreground",
        ],
        140,
    )
    .unwrap_or(if is_light { 0xe45649 } else { 0xd07277 });
    let yellow = pick_opaque_color(
        colors,
        &["terminal.ansiYellow", "editorWarning.foreground"],
        140,
    )
    .unwrap_or(if is_light { 0xc18401 } else { 0xdec184 });

    Palette {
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
    }
}

fn vscode_roles(colors: &Map<String, Value>, pal: &Palette, is_light: bool) -> Roles {
    let d = Roles::derive(pal, is_light);
    let over = |keys: &[&str], under: u32, fallback: u32| {
        pick_over(colors, keys, under).unwrap_or(fallback)
    };
    let editor = pal.editor_dark;

    let title_bar = over(&["titleBar.activeBackground"], pal.surface, d.title_bar);
    let status_bar = over(&["statusBar.background"], pal.surface, d.status_bar);
    let activity_bar = over(&["activityBar.background"], pal.surface, d.activity_bar);
    let panel = over(&["sideBar.background"], pal.surface, d.panel);
    let tab_bar = over(
        &["editorGroupHeader.tabsBackground"],
        pal.surface,
        d.tab_bar,
    );
    let button = over(&["button.background"], pal.surface, d.button);
    let badge = over(
        &["activityBarBadge.background", "badge.background"],
        activity_bar,
        d.badge,
    );

    let term_bg = over(
        &["terminal.background", "panel.background"],
        editor,
        d.terminal.background,
    );
    let terminal = TerminalPalette {
        ansi: pick_terminal(
            colors,
            |name, bright| {
                let mut cap = name.to_owned();
                cap[..1].make_ascii_uppercase();
                if bright {
                    format!("terminal.ansiBright{cap}")
                } else {
                    format!("terminal.ansi{cap}")
                }
            },
            d.terminal,
            term_bg,
        ),
        foreground: over(&["terminal.foreground"], term_bg, d.terminal.foreground),
        background: term_bg,
        selection: over(
            &["terminal.selectionBackground"],
            term_bg,
            d.terminal.selection,
        ),
        cursor: over(&["terminalCursor.foreground"], term_bg, d.terminal.cursor),
    };

    Roles {
        title_bar,
        // A theme that colors a bar but leaves its text unset expects VS
        // Code's default (white on its blue bars), so pick a readable one.
        title_bar_fg: over(
            &["titleBar.activeForeground"],
            title_bar,
            if title_bar == d.title_bar {
                d.title_bar_fg
            } else {
                readable_on(title_bar)
            },
        ),
        status_bar,
        status_bar_fg: over(
            &["statusBar.foreground"],
            status_bar,
            if status_bar == d.status_bar {
                d.status_bar_fg
            } else {
                readable_on(status_bar)
            },
        ),
        activity_bar,
        activity_bar_fg: over(&["activityBar.foreground"], activity_bar, d.activity_bar_fg),
        activity_bar_inactive_fg: over(
            &["activityBar.inactiveForeground"],
            activity_bar,
            d.activity_bar_inactive_fg,
        ),
        panel,
        panel_fg: over(&["sideBar.foreground"], panel, d.panel_fg),
        elevated: over(
            &[
                "editorWidget.background",
                "quickInput.background",
                "menu.background",
            ],
            pal.surface,
            d.elevated,
        ),
        tab_bar,
        tab_active: over(&["tab.activeBackground"], tab_bar, d.tab_active),
        tab_active_fg: over(&["tab.activeForeground"], tab_bar, d.tab_active_fg),
        tab_inactive: over(&["tab.inactiveBackground"], tab_bar, d.tab_inactive),
        tab_inactive_fg: over(&["tab.inactiveForeground"], tab_bar, d.tab_inactive_fg),
        tab_indicator: over(
            &["tab.activeBorderTop", "tab.activeBorder"],
            tab_bar,
            d.tab_indicator,
        ),
        border_focused: over(&["focusBorder"], pal.surface, d.border_focused),
        text_accent: over(&["textLink.foreground"], pal.surface, d.text_accent),
        icon: over(&["icon.foreground"], pal.surface, d.icon),
        button,
        button_fg: over(
            &["button.foreground"],
            button,
            if button == d.button {
                d.button_fg
            } else {
                readable_on(button)
            },
        ),
        button_hover: over(
            &["button.hoverBackground"],
            pal.surface,
            shift(button, if is_light { -12 } else { 14 }),
        ),
        badge,
        badge_fg: over(
            &["activityBarBadge.foreground", "badge.foreground"],
            badge,
            readable_on(badge),
        ),
        error: over(
            &["editorError.foreground", "errorForeground"],
            editor,
            d.error,
        ),
        warning: over(&["editorWarning.foreground"], editor, d.warning),
        info: over(&["editorInfo.foreground"], editor, d.info),
        success: over(
            &["testing.iconPassed", "terminal.ansiGreen"],
            editor,
            d.success,
        ),
        hint: over(&["editorHint.foreground"], editor, d.hint),
        git_added: over(
            &["gitDecoration.addedResourceForeground"],
            panel,
            d.git_added,
        ),
        git_modified: over(
            &["gitDecoration.modifiedResourceForeground"],
            panel,
            d.git_modified,
        ),
        git_deleted: over(
            &["gitDecoration.deletedResourceForeground"],
            panel,
            d.git_deleted,
        ),
        git_ignored: over(
            &["gitDecoration.ignoredResourceForeground"],
            panel,
            d.git_ignored,
        ),
        line_number: over(&["editorLineNumber.foreground"], editor, d.line_number),
        active_line_number: over(
            &["editorLineNumber.activeForeground"],
            editor,
            d.active_line_number,
        ),
        active_line: over(&["editor.lineHighlightBackground"], editor, d.active_line),
        cursor: over(&["editorCursor.foreground"], editor, d.cursor),
        selection_rgba: pick_rgba(colors, &["editor.selectionBackground"])
            .unwrap_or(d.selection_rgba),
        scrollbar_thumb_rgba: pick_rgba(colors, &["scrollbarSlider.background"])
            .unwrap_or(d.scrollbar_thumb_rgba),
        scrollbar_thumb_hover_rgba: pick_rgba(colors, &["scrollbarSlider.hoverBackground"])
            .unwrap_or(d.scrollbar_thumb_hover_rgba),
        terminal,
        ..d
    }
}

fn vscode_syntax(doc: &Value, pal: &Palette) -> Map<String, Value> {
    let mut syntax = Map::new();
    let mut scope_colors: HashMap<&'static str, (String, Option<&'static str>)> = HashMap::new();
    if let Some(tokens) = doc.get("tokenColors").and_then(Value::as_array) {
        for rule in tokens {
            let Some(settings) = rule.get("settings").and_then(Value::as_object) else {
                continue;
            };
            let Some(fg_raw) = settings.get("foreground").and_then(Value::as_str) else {
                continue;
            };
            let Some((r, g, b, _)) = parse_hex_rgba(fg_raw) else {
                continue;
            };
            let fg_hex = fmt_hex(rgb_u32(r, g, b));
            let italic = settings
                .get("fontStyle")
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("italic"))
                .then_some("italic");

            let scopes: Vec<String> = match rule.get("scope") {
                Some(Value::String(s)) => s
                    .split(',')
                    .map(|p| p.trim().to_ascii_lowercase())
                    .collect(),
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|p| p.trim().to_ascii_lowercase())
                    .collect(),
                _ => Vec::new(),
            };

            for sc in scopes {
                for key in map_textmate_scope(&sc) {
                    scope_colors
                        .entry(key)
                        .or_insert_with(|| (fg_hex.clone(), italic));
                }
            }
        }
    }

    for (key, (hex, italic)) in scope_colors {
        let mut obj = Map::new();
        obj.insert("color".into(), Value::String(hex));
        if let Some(style) = italic {
            obj.insert("font_style".into(), Value::String(style.into()));
        }
        syntax.insert(key.into(), Value::Object(obj));
    }
    if syntax.is_empty() {
        populate_fallback_syntax(&mut syntax, pal);
    }
    syntax
}

fn populate_fallback_syntax(syntax: &mut Map<String, Value>, p: &Palette) {
    let entries = [
        ("comment", p.text_muted, true),
        ("keyword", p.purple, false),
        ("string", p.green, false),
        ("function", p.accent, false),
        ("type", p.yellow, false),
        ("number", p.yellow, false),
        ("constant", p.yellow, false),
        ("variable", p.text, false),
        ("property", p.red, false),
        ("tag", p.red, false),
        ("attribute", p.accent, false),
    ];
    for (k, col, italic) in entries {
        let mut obj = Map::new();
        obj.insert("color".into(), Value::String(fmt_hex(col)));
        if italic {
            obj.insert("font_style".into(), Value::String("italic".into()));
        }
        syntax.insert(k.into(), Value::Object(obj));
    }
}

fn parse_hex_rgba(raw: &str) -> Option<(u8, u8, u8, u8)> {
    let hex = raw.trim().strip_prefix('#')?;
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some((r, g, b, 255))
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some((r, g, b, a))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b, 255))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some((r, g, b, a))
        }
        _ => None,
    }
}

fn map_textmate_scope(scope: &str) -> &'static [&'static str] {
    if scope.starts_with("comment") {
        &["comment", "comment.doc"]
    } else if scope.starts_with("keyword.operator") {
        &["operator"]
    } else if scope.starts_with("keyword") || scope.starts_with("storage") {
        &["keyword"]
    } else if scope.starts_with("string") {
        &["string", "string.special"]
    } else if scope.starts_with("constant.numeric") {
        &["number"]
    } else if scope.starts_with("constant.language") {
        &["boolean", "constant"]
    } else if scope.starts_with("constant") {
        &["constant"]
    } else if scope.starts_with("entity.name.function") || scope.starts_with("support.function") {
        &["function", "function.method"]
    } else if scope.starts_with("entity.name.type")
        || scope.starts_with("entity.name.class")
        || scope.starts_with("support.type")
        || scope.starts_with("support.class")
    {
        &["type", "constructor", "enum"]
    } else if scope.starts_with("entity.name.tag") {
        &["tag"]
    } else if scope.starts_with("entity.other.attribute-name") {
        &["attribute", "property"]
    } else if scope.starts_with("variable.parameter") {
        &["variable.special"]
    } else if scope.starts_with("variable.other.property")
        || scope.starts_with("meta.object-literal.key")
    {
        &["property"]
    } else if scope.starts_with("variable") {
        &["variable"]
    } else if scope.starts_with("punctuation") {
        &[
            "punctuation",
            "punctuation.bracket",
            "punctuation.delimiter",
        ]
    } else if scope.starts_with("markup.heading") {
        &["title"]
    } else {
        &[]
    }
}

#[cfg(test)]
mod tests {
    use gpui_component::ThemeConfig;
    use serde_json::Value;

    use super::{convert_vscode_theme, convert_zed_theme_family, InstalledTheme};
    use crate::extensions::strip_jsonc;
    use crate::palette::Roles;

    fn config(theme: &InstalledTheme) -> Value {
        // Must also satisfy gpui-component's schema.
        let _: ThemeConfig = serde_json::from_str(&theme.theme_config_json).unwrap();
        serde_json::from_str(&theme.theme_config_json).unwrap()
    }

    #[test]
    fn converts_zed_theme_with_translucent_blur_bg() {
        let sample = r##"{
            "name": "Dracula",
            "themes": [{
                "name": "Dracula",
                "appearance": "dark",
                "style": {
                    "background": "#b597e033",
                    "surface.background": "#242631ee",
                    "elevated_surface.background": "#1e1925ff",
                    "editor.background": "#282a36ff",
                    "text": "#f8f8f2ff",
                    "text.accent": "#bd93f9ff",
                    "syntax": {
                        "keyword": { "color": "#ff79c6ff" },
                        "comment": { "color": "#6272a4ff", "font_style": "italic" }
                    }
                }
            }]
        }"##;
        let themes = convert_zed_theme_family("zed:dracula", sample);
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].name, "Dracula");
        assert!(!themes[0].is_light);
        // Translucent #b597e033 must be skipped in favor of opaque surface/editor colors.
        assert_eq!(themes[0].palette.bg, 0x242631);
        assert_eq!(themes[0].palette.editor_dark, 0x282a36);
        let cfg: ThemeConfig = serde_json::from_str(&themes[0].theme_config_json).unwrap();
        assert!(cfg.highlight.is_some());
    }

    /// Chrome keys of a Zed theme (shaped like Zed's own One Dark, which
    /// leaves tabs and the status bar translucent or transparent).
    #[test]
    fn zed_chrome_keys_become_roles() {
        let sample = r##"{
            "name": "Sample",
            "themes": [{
                "name": "Sample Dark",
                "appearance": "dark",
                "style": {
                    "border": "#464b57ff",
                    "border.variant": "#363c46ff",
                    "border.focused": "#47679eff",
                    "surface.background": "#2f343eff",
                    "elevated_surface.background": "#2f343eff",
                    "panel.background": "#2f343eff",
                    "title_bar.background": "#3b414dff",
                    "status_bar.background": "#3b414dff",
                    "tab_bar.background": "#2f343eff",
                    "tab.inactive_background": "#00000000",
                    "tab.active_background": "#282c33ff",
                    "editor.background": "#282c33ff",
                    "editor.active_line.background": "#2f343ebf",
                    "text": "#dce0e5ff",
                    "text.muted": "#a9afbcff",
                    "text.accent": "#74ade8ff",
                    "icon": "#dce0e5ff",
                    "icon.muted": "#a9afbcff",
                    "error": "#d07277ff",
                    "warning": "#dec184ff",
                    "success": "#a1c181ff",
                    "created": "#a7c1abff",
                    "modified": "#d3b020ff",
                    "deleted": "#d07277ff",
                    "players": [{ "cursor": "#74ade8ff", "selection": "#74ade83d", "background": "#74ade8ff" }],
                    "scrollbar.thumb.background": "#c8ccd44c",
                    "terminal.background": "#282c33ff",
                    "terminal.ansi.red": "#e06c75ff",
                    "terminal.ansi.bright_red": "#ea858bff",
                    "terminal.ansi.magenta": "#c678ddff"
                }
            }]
        }"##;
        let theme = &convert_zed_theme_family("zed:sample", sample)[0];
        let roles = theme.roles.unwrap();
        // Zed's `border.variant` is the subtle divider, `border` the outline.
        assert_eq!(theme.palette.border, 0x363c46);
        assert_eq!(theme.palette.border_strong, 0x464b57);
        assert_eq!(roles.title_bar, 0x3b414d);
        assert_eq!(roles.status_bar, 0x3b414d);
        assert_eq!(roles.tab_bar, 0x2f343e);
        assert_eq!(roles.tab_active, 0x282c33);
        // Transparent inactive tabs show the tab bar beneath them.
        assert_eq!(roles.tab_inactive, 0x2f343e);
        assert_eq!(roles.border_focused, 0x47679e);
        assert_eq!(roles.icon, 0xdce0e5);
        assert_eq!(roles.git_added, 0xa7c1ab);
        assert_eq!(roles.git_modified, 0xd3b020);
        // Translucent active line is composited over the editor, not dropped.
        assert_eq!(roles.active_line, 0x2d323b);
        assert_eq!(roles.selection_rgba, 0x74ad_e83d);
        assert_eq!(roles.scrollbar_thumb_rgba, 0xc8cc_d44c);
        assert_eq!(roles.terminal.ansi[1], 0xe06c75);
        assert_eq!(roles.terminal.ansi[9], 0xea858b);
        assert_eq!(roles.terminal.ansi[5], 0xc678dd);
        assert_eq!(theme.palette.purple, 0xc678dd);

        let cfg = config(theme);
        assert_eq!(cfg["colors"]["title_bar.background"], "#3b414d");
        assert_eq!(cfg["colors"]["status_bar.background"], "#3b414d");
        assert_eq!(cfg["colors"]["tab.active.background"], "#282c33");
        assert_eq!(cfg["colors"]["ring"], "#47679e");
        assert_eq!(cfg["highlight"]["created"], "#a7c1ab");
    }

    #[test]
    fn converts_vscode_jsonc_theme_to_valid_theme_config() {
        let raw = r##"{
            // Line comment inside VS Code theme
            "name": "Nord Test",
            "type": "dark",
            "colors": {
                "editor.background": "#2e3440",
                "editor.foreground": "#d8dee9",
                "sideBar.background": "#272c36",
                "focusBorder": "#88c0d0",
            },
            /* Block comment */
            "tokenColors": [
                { "scope": "comment", "settings": { "foreground": "#616e88", "fontStyle": "italic" } },
                { "scope": ["keyword", "storage.type"], "settings": { "foreground": "#81a1c1" } },
                { "scope": "string", "settings": { "foreground": "#a3be8c" } },
            ],
        }"##;
        let cleaned = strip_jsonc(raw);
        assert!(serde_json::from_str::<serde_json::Value>(&cleaned).is_ok());
        let theme =
            convert_vscode_theme("vsx:arcticicestudio.nord", "Nord", "vs-dark", raw).unwrap();
        assert_eq!(theme.palette.editor_dark, 0x2e3440);
        assert_eq!(theme.palette.accent, 0x88c0d0);
        let cfg: ThemeConfig = serde_json::from_str(&theme.theme_config_json).unwrap();
        assert!(cfg.highlight.is_some());
    }

    /// Workbench keys of a VS Code theme with a colored status bar, a tab
    /// accent line and its own terminal colors (the common case for popular
    /// themes such as GitHub Dark or Night Owl).
    #[test]
    fn vscode_workbench_keys_become_roles() {
        let raw = r##"{
            "type": "dark",
            "colors": {
                "editor.background": "#0d1117",
                "editor.foreground": "#e6edf3",
                "editorLineNumber.foreground": "#6e7681",
                "editorLineNumber.activeForeground": "#e6edf3",
                "editor.lineHighlightBackground": "#6e76811a",
                "editor.selectionBackground": "#264f78",
                "editorCursor.foreground": "#2f81f7",
                "titleBar.activeBackground": "#010409",
                "titleBar.activeForeground": "#7d8590",
                "statusBar.background": "#1f6feb",
                "activityBar.background": "#010409",
                "activityBar.foreground": "#e6edf3",
                "activityBar.inactiveForeground": "#7d8590",
                "activityBarBadge.background": "#1f6feb",
                "activityBarBadge.foreground": "#ffffff",
                "sideBar.background": "#010409",
                "sideBar.foreground": "#e6edf3",
                "editorGroupHeader.tabsBackground": "#010409",
                "tab.activeBackground": "#0d1117",
                "tab.activeForeground": "#e6edf3",
                "tab.inactiveBackground": "#010409",
                "tab.inactiveForeground": "#7d8590",
                "tab.activeBorderTop": "#f78166",
                "editorWidget.background": "#161b22",
                "focusBorder": "#1f6feb",
                "textLink.foreground": "#2f81f7",
                "button.background": "#238636",
                "button.foreground": "#ffffff",
                "button.hoverBackground": "#2ea043",
                "editorError.foreground": "#f85149",
                "editorWarning.foreground": "#d29922",
                "gitDecoration.addedResourceForeground": "#3fb950",
                "gitDecoration.modifiedResourceForeground": "#d29922",
                "gitDecoration.deletedResourceForeground": "#f85149",
                "scrollbarSlider.background": "#8b949e33",
                "terminal.foreground": "#e6edf3",
                "terminal.ansiBlack": "#484f58",
                "terminal.ansiRed": "#ff7b72",
                "terminal.ansiBrightRed": "#ffa198",
                "terminal.ansiBlue": "#58a6ff",
                "terminal.ansiCyan": "#39c5cf"
            },
            "tokenColors": []
        }"##;
        let theme =
            convert_vscode_theme("vsx:github.theme", "GitHub Dark", "vs-dark", raw).unwrap();
        let r = theme.roles.unwrap();
        assert_eq!(r.title_bar, 0x010409);
        assert_eq!(r.title_bar_fg, 0x7d8590);
        assert_eq!(r.status_bar, 0x1f6feb);
        // No statusBar.foreground: text must still read on the blue bar.
        assert_eq!(r.status_bar_fg, 0xffffff);
        assert_eq!((r.activity_bar, r.activity_bar_fg), (0x010409, 0xe6edf3));
        assert_eq!(r.activity_bar_inactive_fg, 0x7d8590);
        assert_eq!((r.badge, r.badge_fg), (0x1f6feb, 0xffffff));
        assert_eq!((r.panel, r.panel_fg), (0x010409, 0xe6edf3));
        assert_eq!(
            (r.tab_bar, r.tab_active, r.tab_inactive),
            (0x010409, 0x0d1117, 0x010409)
        );
        assert_eq!((r.tab_active_fg, r.tab_inactive_fg), (0xe6edf3, 0x7d8590));
        assert_eq!(r.tab_indicator, 0xf78166);
        assert_eq!(r.elevated, 0x161b22);
        assert_eq!(r.border_focused, 0x1f6feb);
        assert_eq!(r.text_accent, 0x2f81f7);
        assert_eq!(
            (r.button, r.button_fg, r.button_hover),
            (0x238636, 0xffffff, 0x2ea043)
        );
        assert_eq!((r.error, r.warning), (0xf85149, 0xd29922));
        assert_eq!(
            (r.git_added, r.git_modified, r.git_deleted),
            (0x3fb950, 0xd29922, 0xf85149)
        );
        assert_eq!((r.line_number, r.active_line_number), (0x6e7681, 0xe6edf3));
        assert_eq!(r.cursor, 0x2f81f7);
        assert_eq!(r.selection_rgba, 0x264f_78ff);
        assert_eq!(r.scrollbar_thumb_rgba, 0x8b94_9e33);
        assert_eq!(r.terminal.ansi[0], 0x484f58);
        assert_eq!(r.terminal.ansi[1], 0xff7b72);
        assert_eq!(r.terminal.ansi[9], 0xffa198);
        assert_eq!(r.terminal.ansi[4], 0x58a6ff);
        assert_eq!(r.terminal.foreground, 0xe6edf3);
        // No terminal.background: VS Code draws the terminal on the editor.
        assert_eq!(r.terminal.background, 0x0d1117);

        let cfg = config(&theme);
        assert_eq!(cfg["colors"]["status_bar.background"], "#1f6feb");
        assert_eq!(cfg["colors"]["tab.active.foreground"], "#e6edf3");
        assert_eq!(cfg["colors"]["primary.background"], "#238636");
        assert_eq!(cfg["colors"]["popover.background"], "#161b22");
        assert_eq!(cfg["colors"]["base.blue"], "#58a6ff");
        assert_eq!(cfg["colors"]["base.cyan"], "#39c5cf");
        assert_eq!(cfg["highlight"]["error"], "#f85149");
    }

    /// A theme with only an editor background still gets every role, from
    /// the same derivation the built-ins fall back on.
    #[test]
    fn sparse_vscode_theme_derives_roles() {
        let raw =
            r##"{ "colors": { "editor.background": "#fdf6e3", "editor.foreground": "#657b83" } }"##;
        let theme = convert_vscode_theme("vsx:sparse", "Sparse", "vs", raw).unwrap();
        assert!(theme.is_light);
        assert_eq!(theme.roles.unwrap(), Roles::derive(&theme.palette, true));
        config(&theme);
    }

    /// VS Code's light themes pair a dark activity bar with a light sidebar:
    /// the dark bar must stay the activity bar's own color, not the surface
    /// every panel and menu is painted with.
    #[test]
    fn vscode_light_theme_keeps_light_panels_beside_a_dark_activity_bar() {
        let raw = r##"{ "colors": {
            "editor.background": "#ffffff",
            "sideBar.background": "#f3f3f3",
            "activityBar.background": "#2c2c2c",
            "statusBar.background": "#007acc"
        } }"##;
        let theme = convert_vscode_theme("vsx:light", "Light", "vs", raw).unwrap();
        let roles = theme.roles.unwrap();
        assert_eq!(theme.palette.surface, 0xf3f3f3);
        assert_eq!(roles.panel, 0xf3f3f3);
        assert_eq!(roles.activity_bar, 0x2c2c2c);
        config(&theme);
    }

    /// Hints and captions stay neutral when only the line numbers are tinted.
    #[test]
    fn vscode_placeholder_text_ignores_tinted_line_numbers() {
        let raw = r##"{ "colors": {
            "editor.background": "#ffffff",
            "editor.foreground": "#000000",
            "editorLineNumber.foreground": "#237893"
        } }"##;
        let theme = convert_vscode_theme("vsx:light", "Light", "vs", raw).unwrap();
        assert_ne!(theme.palette.text_placeholder, 0x237893);
        assert_eq!(theme.roles.unwrap().line_number, 0x237893);
    }

    /// Registries written before roles existed have no `roles` field.
    #[test]
    fn legacy_registry_entry_derives_roles() {
        let theme = convert_vscode_theme("vsx:x", "X", "vs-dark", r#"{"colors":{}}"#).unwrap();
        let mut legacy = serde_json::to_value(&theme).unwrap();
        legacy.as_object_mut().unwrap().remove("roles");
        let restored: InstalledTheme = serde_json::from_value(legacy).unwrap();
        assert!(restored.roles.is_none());
        assert_eq!(
            restored.colors().roles,
            Roles::derive(&theme.palette, theme.is_light)
        );
    }
}
