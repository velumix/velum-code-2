//! Keyboard-first floating IDE modals: Quick Open (`Ctrl+P`), Go-to-Symbol
//! (`Ctrl+Shift+O` / `Ctrl+T`), Inline AI Edit (`Ctrl+K`), Go-to-Line (`Ctrl+G`),
//! and LSP Quick Fixes (`Ctrl+.`).
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::highlighter::DiagnosticSeverity;
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use gpui_kit_assets::IconName as KitIcon;

use crate::hud::{HudChamfer as _, HudMaterial};
use crate::motion;
use crate::ui::UiStyled as _;
use crate::{palette as c, ProblemsFilter, SymbolMode, Workspace, CONTENT_WIDTH, MONO};

impl Workspace {
    /// Fuzzy Quick File Opener (`Ctrl+P`), floating above the workspace.
    pub(crate) fn quick_open_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.quick_open_open {
            return div().into_any_element();
        }
        let raw_query = self.quick_open_query.read(cx).value().to_string();
        let goto_mode = raw_query.trim_start().starts_with(':');
        let rows: Vec<AnyElement> = if goto_mode {
            let parsed = crate::editor::parse_goto_line(&raw_query);
            let label = match parsed {
                Some((line, Some(col))) => format!("Go to Line {line}, Column {col}"),
                Some((line, None)) => format!("Go to Line {line}"),
                None => "Type a line number (e.g. :42 or :42:10)…".to_owned(),
            };
            vec![h_flex()
                .id(("quick-open-row", 0usize))
                .gap_2()
                .px_2p5()
                .py_1p5()
                .radius_control()
                .cursor_pointer()
                .bg(c::element_selected())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.quick_open_run_selected(window, cx);
                }))
                .child(
                    Icon::new(IconName::ArrowRight)
                        .xsmall()
                        .text_color(c::accent()),
                )
                .child(
                    div()
                        .flex_1()
                        .text_body()
                        .text_color(c::text())
                        .child(label),
                )
                .child(
                    div()
                        .text_meta()
                        .text_color(c::text_subtle())
                        .child("Enter"),
                )
                .into_any_element()]
        } else {
            let matches = self.quick_open_matches(cx);
            let selected = if matches.is_empty() {
                0
            } else {
                self.modal_selected_index.min(matches.len() - 1)
            };
            matches
                .into_iter()
                .enumerate()
                .map(|(ix, file)| {
                    let path = file.path.clone();
                    let rel = file.rel.clone();
                    let (dir_part, file_name) = match rel.rsplit_once('/') {
                        Some((dir, name)) => (Some(dir.to_owned()), name.to_owned()),
                        None => (None, rel.clone()),
                    };
                    let lang = crate::languages::detect_for_path(&path, None);
                    let icon_path = crate::extensions::resolve_file_icon(&path);
                    h_flex()
                        .id(("quick-open-row", ix))
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .radius_control()
                        .cursor_pointer()
                        .hover(|s| s.bg(c::element_hover()))
                        .when(ix == selected, |d| d.bg(c::element_selected()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.quick_open_open = false;
                            this.quick_open_query
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.open_in_editor(path.clone(), None, None, window, cx);
                        }))
                        .child(if let Some(icon_path) = icon_path {
                            img(icon_path)
                                .size(px(15.))
                                .object_fit(ObjectFit::Contain)
                                .flex_none()
                                .into_any_element()
                        } else {
                            div()
                                .size(px(7.))
                                .rounded_full()
                                .bg(lang.hsla())
                                .flex_none()
                                .into_any_element()
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_body()
                                        .font_medium()
                                        .text_color(c::text())
                                        .child(file_name),
                                )
                                .when_some(dir_part, |row, dir| {
                                    row.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_meta()
                                            .text_color(c::text_subtle())
                                            .child(dir),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child(lang.label),
                        )
                        .into_any_element()
                })
                .collect()
        };

        motion::backdrop_fade(
            "modal-quick-open-scrim",
            div()
                .absolute()
                .inset_0()
                .pt(px(46.))
                .flex()
                .items_start()
                .justify_center()
                .px_6()
                .bg(c::overlay())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_quick_open(window, cx)),
                )
                .child(motion::sheet_enter(
                    "modal-quick-open-sheet",
                    v_flex()
                        .w(px(580.))
                        .max_w_full()
                        .chamfer_modal()
                        .border_1()
                        .border_color(c::accent().opacity(0.70))
                        .bg(HudMaterial::modal(c::elevated(), c::accent(), 0.85, 0.80))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .p_2()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .px_1()
                                .child(Icon::new(IconName::Search).small().text_color(c::accent()))
                                .child(
                                    div().flex_1().child(
                                        Textarea::new(&self.quick_open_query)
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                                )
                                .child(
                                    Button::new("quick-open-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(KitIcon::X)
                                        .tooltip("Close (Esc)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_quick_open(window, cx);
                                        })),
                                ),
                        )
                        .child(div().h(px(1.)).bg(c::border()))
                        .when(self.quick_open_loading && rows.is_empty(), |d| {
                            d.child(crate::motion::loading_rows(
                                "quick-open-loading",
                                "Indexing workspace files…",
                                4,
                            ))
                        })
                        .when(!self.quick_open_loading && rows.is_empty(), |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_2()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child("No matching files in this workspace."),
                            )
                        })
                        .child(
                            v_flex()
                                .id("quick-open-scroll")
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .track_scroll(&self.modal_scroll)
                                .gap_0p5()
                                .children(rows),
                        ),
                )),
        )
        .into_any_element()
    }

    /// Floating Go-to-Symbol modal (`Ctrl+Shift+O` document outline / `Ctrl+T` workspace symbols).
    pub(crate) fn symbol_picker_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.symbol_picker_open {
            return div().into_any_element();
        }
        let query = self.symbol_picker_query.read(cx).value().to_string();
        let workspace_root = std::path::PathBuf::from(self.workspace_path());
        let matches = crate::lsp::filter_symbols(&self.symbol_items, &query, 24);
        let selected = if matches.is_empty() {
            0
        } else {
            self.modal_selected_index.min(matches.len() - 1)
        };
        let rows: Vec<AnyElement> = matches
            .into_iter()
            .enumerate()
            .map(|(ix, sym)| {
                let path = sym.path.clone();
                let line = sym.line;
                let col = sym.column;
                let rel = path
                    .strip_prefix(&workspace_root)
                    .map(|p| p.display().to_string().replace('\\', "/"))
                    .unwrap_or_else(|_| {
                        path.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_owned()
                    });
                let kind_color = match sym.kind {
                    "fn" | "method" | "ctor" => c::accent(),
                    "struct" | "class" | "enum" | "iface" | "type" => c::yellow(),
                    "mod" | "ns" | "pkg" => c::purple(),
                    "const" | "prop" | "field" => c::green(),
                    _ => c::text_muted(),
                };
                h_flex()
                    .id(("symbol-row", ix))
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .when(ix == selected, |d| d.bg(c::element_selected()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_symbol_picker(window, cx);
                        this.open_in_editor(path.clone(), Some(line), Some(col), window, cx);
                    }))
                    .child(
                        div()
                            .w(px(46.))
                            .flex_none()
                            .text_meta()
                            .font_semibold()
                            .text_color(kind_color)
                            .child(sym.kind),
                    )
                    .child(
                        div()
                            .text_label()
                            .text_color(c::text())
                            .truncate()
                            .child(sym.name.clone()),
                    )
                    .when_some(sym.container.clone(), |d, container| {
                        d.child(
                            div()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .truncate()
                                .child(container),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(format!("{rel}:{line}")),
                    )
                    .into_any_element()
            })
            .collect();

        let mode_btn = |id: &'static str, label: &'static str, active: bool| {
            h_flex()
                .id(id)
                .px_2()
                .row_compact()
                .radius_control()
                .text_meta()
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(c::element_selected())
                        .text_color(c::text())
                        .font_medium()
                })
                .when(!active, |d| {
                    d.text_color(c::text_muted())
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                })
                .child(label)
        };

        motion::backdrop_fade(
            "modal-symbol-scrim",
            div()
                .absolute()
                .inset_0()
                .pt(px(46.))
                .flex()
                .items_start()
                .justify_center()
                .px_6()
                .bg(c::overlay())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_symbol_picker(window, cx)),
                )
                .child(motion::sheet_enter(
                    "modal-symbol-sheet",
                    v_flex()
                        .w(px(620.))
                        .max_w_full()
                    .chamfer_modal()
                    .border_1()
                    .border_color(c::accent().opacity(0.70))
                    .bg(HudMaterial::modal(c::elevated(), c::accent(), 0.85, 0.80))
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .px_1()
                            .child(
                                mode_btn(
                                    "sym-mode-doc",
                                    "File Outline (Ctrl+Shift+O)",
                                    self.symbol_picker_mode == SymbolMode::Document,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_symbol_picker(SymbolMode::Document, window, cx);
                                })),
                            )
                            .child(
                                mode_btn(
                                    "sym-mode-ws",
                                    "Workspace Symbols (Ctrl+T)",
                                    self.symbol_picker_mode == SymbolMode::Workspace,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_symbol_picker(SymbolMode::Workspace, window, cx);
                                })),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("symbol-picker-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .tooltip("Close")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_symbol_picker(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .radius_control()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .child(Icon::new(IconName::Search).small().text_color(c::accent()))
                            .child(
                                div().flex_1().child(
                                    Textarea::new(&self.symbol_picker_query)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            ),
                    )
                    .when(self.symbol_loading && rows.is_empty(), |d| {
                        d.child(
                            crate::motion::loading_rows("symbol-loading", "Querying language server symbols…", 4),
                        )
                    })
                    .when(!self.symbol_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_meta()
                                .text_color(c::text_muted())
                                .child("No matching symbols (make sure a language server is active for this file)."),
                        )
                    })
                    .child(
                        v_flex()
                            .id("symbol-picker-scroll")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .track_scroll(&self.modal_scroll)
                            .gap_0p5()
                            .children(rows),
                    ),
                )),
        )
        .into_any_element()
    }

    /// Floating Inline AI Edit prompt (`Ctrl+K`) anchored over the active editor.
    pub(crate) fn inline_edit_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.inline_edit_open {
            return div().into_any_element();
        }
        let target_label = self
            .inline_edit_target
            .as_ref()
            .map(|t| t.display_ref.clone())
            .unwrap_or_else(|| "Active file".into());
        let preview_snippet = self
            .inline_edit_target
            .as_ref()
            .and_then(|t| t.selected_code.as_deref())
            .map(|code| {
                let lines: Vec<&str> = code.lines().take(4).collect();
                let mut joined = lines.join("\n");
                if code.lines().count() > 4 {
                    joined.push_str("\n…");
                }
                joined
            });
        let provider_hint = format!(
            "{} · {}",
            self.active_provider().label(),
            self.model_label()
        );

        motion::backdrop_fade(
            "modal-inline-edit-scrim",
            div()
                .absolute()
                .inset_0()
                .pt(px(46.))
                .flex()
                .items_start()
                .justify_center()
                .px_6()
                .bg(c::overlay())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_inline_edit(window, cx)),
                )
                .child(motion::sheet_enter(
                    "modal-inline-edit-sheet",
                    v_flex()
                        .w(px(640.))
                        .max_w_full()
                        .chamfer_modal()
                        .border_1()
                        .border_color(c::accent())
                        .bg(HudMaterial::modal(c::elevated(), c::accent(), 0.95, 0.85))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .p_2p5()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Icon::new(IconName::Bot).small().text_color(c::accent()))
                                .child(
                                    div()
                                        .text_meta()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .child("INLINE AI EDIT (Ctrl+K)"),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .radius_control()
                                        .bg(c::element())
                                        .text_meta()
                                        .text_color(c::accent())
                                        .truncate()
                                        .child(target_label),
                                )
                                .child(div().flex_1())
                                .child(
                                    Button::new("inline-edit-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(KitIcon::X)
                                        .tooltip("Close")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_inline_edit(window, cx);
                                        })),
                                ),
                        )
                        .when_some(preview_snippet, |d, snippet| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_1p5()
                                    .radius_control()
                                    .bg(c::editor_dark())
                                    .border_1()
                                    .border_color(c::border())
                                    .font_family(crate::MONO)
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(snippet),
                            )
                        })
                        .child(
                            div()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .px_2()
                                .py_1()
                                .child(
                                    Textarea::new(&self.inline_edit_input)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(format!("Sending via {provider_hint}")),
                                )
                                .child(
                                    Button::new("inline-edit-cancel")
                                        .ghost()
                                        .xsmall()
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_inline_edit(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("inline-edit-submit")
                                        .primary()
                                        .xsmall()
                                        .icon(IconName::Bot)
                                        .label("Apply with Agent")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_inline_edit(window, cx);
                                        })),
                                ),
                        ),
                )),
        )
        .into_any_element()
    }

    /// Floating Go-to-Line modal (`Ctrl+G`) supporting `line` and `line:col`.
    pub(crate) fn goto_line_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.goto_line_open {
            return div().into_any_element();
        }
        let max_lines = self.active_editor().read(cx).active_line_count(cx);
        let hint = match max_lines {
            Some(total) => format!("Type line or line:col (1–{total}) — Enter jumps, Esc cancels"),
            None => "Open a file to jump to a line.".into(),
        };
        motion::backdrop_fade(
            "modal-goto-line-scrim",
            div()
                .absolute()
                .inset_0()
                .pt(px(46.))
                .flex()
                .items_start()
                .justify_center()
                .px_6()
                .bg(c::overlay())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_goto_line(window, cx)),
                )
                .child(motion::sheet_enter(
                    "modal-goto-line-sheet",
                    v_flex()
                        .w(px(420.))
                        .max_w_full()
                        .chamfer_modal()
                        .border_1()
                        .border_color(c::accent().opacity(0.70))
                        .bg(HudMaterial::modal(c::elevated(), c::accent(), 0.85, 0.80))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .p_2()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .px_1()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(c::text_muted())
                                        .child("GO TO LINE (Ctrl+G)"),
                                )
                                .child(
                                    Button::new("goto-line-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(KitIcon::X)
                                        .tooltip("Close (Esc)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_goto_line(window, cx);
                                        })),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .px_2()
                                .py_1()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .child(
                                    div().flex_1().child(
                                        Textarea::new(&self.goto_line_query)
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                                )
                                .child(
                                    Button::new("goto-line-go")
                                        .primary()
                                        .xsmall()
                                        .label("Go")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_goto_line(window, cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .px_1()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child(hint),
                        ),
                )),
        )
        .into_any_element()
    }

    /// Floating `Ctrl+.` LSP Quick Fix / Code Actions modal.
    pub(crate) fn quick_fix_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.quick_fix_open {
            return div().into_any_element();
        }
        let selected = if self.quick_fix_items.is_empty() {
            0
        } else {
            self.modal_selected_index
                .min(self.quick_fix_items.len() - 1)
        };
        let rows: Vec<AnyElement> = self
            .quick_fix_items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let is_sel = ix == selected;
                h_flex()
                    .id(("quick-fix-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .when(is_sel, |d| d.bg(c::element_selected()))
                    .when(!is_sel, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_quick_fix(ix, window, cx);
                    }))
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .radius_control()
                            .bg(c::element())
                            .text_meta()
                            .text_color(if item.is_preferred {
                                c::green()
                            } else {
                                c::accent()
                            })
                            .child(if item.is_preferred {
                                format!("★ {}", item.kind)
                            } else {
                                item.kind.clone()
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_label()
                            .text_color(c::text())
                            .child(item.title.clone()),
                    )
                    .into_any_element()
            })
            .collect();

        motion::backdrop_fade(
            "modal-quick-fix-scrim",
            div()
                .absolute()
                .inset_0()
                .pt(px(58.))
                .flex()
                .items_start()
                .justify_center()
                .bg(c::overlay())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
                )
                .child(motion::sheet_enter(
                    "modal-quick-fix-sheet",
                    v_flex()
                        .w(px(520.))
                        .max_w(px(640.))
                        .chamfer_modal()
                        .border_1()
                        .border_color(c::accent().opacity(0.70))
                        .bg(HudMaterial::modal(c::elevated(), c::accent(), 0.85, 0.80))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .p_2()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(c::text_muted())
                                        .child(
                                            "QUICK FIX & CODE ACTIONS (Ctrl+.) · Up/Down, Enter",
                                        ),
                                )
                                .child(
                                    Button::new("quick-fix-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(KitIcon::X)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.quick_fix_open = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .when(self.quick_fix_loading, |d| {
                            d.child(crate::motion::loading_rows(
                                "quick-fix-loading",
                                "Querying language server code actions…",
                                3,
                            ))
                        })
                        .when(!self.quick_fix_loading && rows.is_empty(), |d| {
                            d.child(
                                h_flex()
                                    .px_2()
                                    .py_2()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_meta()
                                            .text_color(c::text_muted())
                                            .child("No LSP quick fixes at cursor."),
                                    )
                                    .child(
                                        Button::new("quick-fix-ask-agent")
                                            .primary()
                                            .xsmall()
                                            .icon(IconName::Bot)
                                            .label("Fix with Agent")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.quick_fix_open = false;
                                                if let Some(prob) = this
                                                    .all_workspace_problems(cx)
                                                    .into_iter()
                                                    .next()
                                                {
                                                    this.fix_problem_with_agent(prob, window, cx);
                                                } else {
                                                    this.open_inline_edit(window, cx);
                                                }
                                            })),
                                    ),
                            )
                        })
                        .child(
                            v_flex()
                                .id("quick-fix-scroll")
                                .max_h(px(300.))
                                .overflow_y_scroll()
                                .track_scroll(&self.modal_scroll)
                                .gap_0p5()
                                .children(rows),
                        ),
                )),
        )
        .into_any_element()
    }

    /// Floating LSP Find All References picker (`Shift+F12`).
    pub(crate) fn references_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.references_open {
            return div().into_any_element();
        }
        let ws = std::path::PathBuf::from(self.workspace_path());
        let selected = if self.references_items.is_empty() {
            0
        } else {
            self.modal_selected_index
                .min(self.references_items.len() - 1)
        };
        let rows: Vec<AnyElement> = self
            .references_items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let rel = item
                    .path
                    .strip_prefix(&ws)
                    .unwrap_or(&item.path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let loc = format!("{rel}:{}:{}", item.line, item.column);
                let preview = item.preview.clone();
                v_flex()
                    .id(("ref-row", ix))
                    .px_2p5()
                    .py_1p5()
                    .gap_0p5()
                    .radius_control()
                    .cursor_pointer()
                    .when(ix == selected, |d| d.bg(c::element_selected()))
                    .when(ix != selected, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.jump_reference(ix, window, cx);
                    }))
                    .child(
                        div()
                            .text_meta()
                            .font_medium()
                            .text_color(c::accent())
                            .truncate()
                            .child(loc),
                    )
                    .when(!preview.is_empty(), |row| {
                        row.child(
                            div()
                                .font_family(MONO)
                                .text_meta()
                                .text_color(c::text_muted())
                                .truncate()
                                .child(preview),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        motion::backdrop_fade(
            "modal-refs-scrim",
            div()
                .absolute()
                .inset_0()
                .pt(px(46.))
                .flex()
                .items_start()
                .justify_center()
                .px_6()
                .bg(c::overlay())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
                )
                .child(motion::sheet_enter(
                    "modal-refs-sheet",
                    v_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .chamfer_modal()
                        .border_1()
                        .border_color(c::accent().opacity(0.70))
                        .bg(HudMaterial::modal(c::elevated(), c::accent(), 0.85, 0.80))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .p_2()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .px_1()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_meta()
                                        .font_semibold()
                                        .text_color(c::text_muted())
                                        .child(format!(
                                            "REFERENCES ({})",
                                            self.references_items.len()
                                        )),
                                )
                                .child(
                                    Button::new("references-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(KitIcon::X)
                                        .tooltip("Close (Esc)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_all_overlays(window, cx);
                                        })),
                                ),
                        )
                        .child(div().h(px(1.)).bg(c::border()))
                        .when(self.references_loading, |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_2()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child("Searching language server references…"),
                            )
                        })
                        .when(!self.references_loading && rows.is_empty(), |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_2()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child("No references found at cursor."),
                            )
                        })
                        .child(
                            v_flex()
                                .id("references-scroll")
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .track_scroll(&self.modal_scroll)
                                .gap_0p5()
                                .children(rows),
                        ),
                )),
        )
        .into_any_element()
    }

    /// Floating Workspace Problems panel (`Ctrl+Shift+M`) with severity filters
    /// and one-click "Fix with Agent" action per diagnostic.
    pub(crate) fn problems_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.problems_open {
            return div().into_any_element();
        }
        let all_raw = self.all_workspace_problems(cx);
        let total_all = all_raw.len();
        let total_err = all_raw
            .iter()
            .filter(|p| p.severity == DiagnosticSeverity::Error)
            .count();
        let total_warn = all_raw
            .iter()
            .filter(|p| p.severity == DiagnosticSeverity::Warning)
            .count();
        let items = self.collect_problems(cx);
        let selected = if items.is_empty() {
            0
        } else {
            self.modal_selected_index.min(items.len() - 1)
        };
        let rows: Vec<AnyElement> = items
            .into_iter()
            .take(80)
            .enumerate()
            .map(|(ix, prob)| {
                let jump_path = prob.path.clone();
                let line = prob.line;
                let col = prob.column;
                let fix_prob = prob.clone();
                let (icon, color) = match prob.severity {
                    DiagnosticSeverity::Error => (IconName::CircleX, c::red()),
                    DiagnosticSeverity::Warning => (IconName::TriangleAlert, c::yellow()),
                    _ => (IconName::Info, c::accent()),
                };
                h_flex()
                    .id(("problems-row", ix))
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .when(ix == selected, |d| d.bg(c::element_selected()))
                    .when(ix != selected, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.problems_open = false;
                        this.open_in_editor(jump_path.clone(), Some(line), Some(col), window, cx);
                    }))
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text())
                                    .truncate()
                                    .child(prob.message),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .truncate()
                                    .child(format!("{}:{}:{}", prob.rel, line, col)),
                            ),
                    )
                    .child(
                        Button::new(("problem-fix-agent", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Bot)
                            .label("Fix")
                            .tooltip("Send this diagnostic to Velum Agent")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.fix_problem_with_agent(fix_prob.clone(), window, cx);
                            })),
                    )
                    .into_any_element()
            })
            .collect();

        let filter_pill = |id: &'static str, label: String, mode: ProblemsFilter, active: bool| {
            let btn = Button::new(id).xsmall().label(label);
            let btn = if active { btn.primary() } else { btn.ghost() };
            btn.on_click(cx.listener(move |this, _, _, cx| {
                this.problems_filter = mode;
                this.modal_selected_index = 0;
                this.modal_scroll.scroll_to_item(0);
                cx.notify();
            }))
        };

        motion::backdrop_fade(
            "modal-problems-scrim",
            div()
                .absolute()
                .inset_0()
                .pt(px(46.))
                .flex()
                .items_start()
                .justify_center()
                .px_6()
                .bg(c::overlay())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
                )
                .child(motion::sheet_enter(
                    "modal-problems-sheet",
                    v_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .chamfer_modal()
                        .border_1()
                        .border_color(c::accent().opacity(0.70))
                        .bg(HudMaterial::modal(c::elevated(), c::accent(), 0.85, 0.80))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .p_2()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .px_1()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_meta()
                                        .font_semibold()
                                        .text_color(c::text_muted())
                                        .child("PROBLEMS"),
                                )
                                .child(filter_pill(
                                    "prob-filter-all",
                                    format!("All ({total_all})"),
                                    ProblemsFilter::All,
                                    self.problems_filter == ProblemsFilter::All,
                                ))
                                .child(filter_pill(
                                    "prob-filter-err",
                                    format!("Errors ({total_err})"),
                                    ProblemsFilter::Errors,
                                    self.problems_filter == ProblemsFilter::Errors,
                                ))
                                .child(filter_pill(
                                    "prob-filter-warn",
                                    format!("Warnings ({total_warn})"),
                                    ProblemsFilter::Warnings,
                                    self.problems_filter == ProblemsFilter::Warnings,
                                ))
                                .child(div().flex_1())
                                .child(
                                    Button::new("problems-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(KitIcon::X)
                                        .tooltip("Close (Esc)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_all_overlays(window, cx);
                                        })),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .px_2()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .child(
                                    Icon::new(IconName::Search)
                                        .xsmall()
                                        .text_color(c::text_subtle()),
                                )
                                .child(
                                    div().flex_1().child(
                                        Textarea::new(&self.problems_query)
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                                ),
                        )
                        .when(rows.is_empty(), |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .py_3()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child("No matching problems."),
                            )
                        })
                        .child(
                            v_flex()
                                .id("problems-scroll")
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .track_scroll(&self.modal_scroll)
                                .gap_0p5()
                                .children(rows),
                        ),
                )),
        )
        .into_any_element()
    }
}
