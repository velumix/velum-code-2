//! Keyboard-first floating IDE modals: Quick Open (`Ctrl+P`), Go-to-Symbol
//! (`Ctrl+Shift+O` / `Ctrl+T`), Inline AI Edit (`Ctrl+K`), Go-to-Line (`Ctrl+G`),
//! and LSP Quick Fixes (`Ctrl+.`).
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use gpui_kit_assets::IconName as KitIcon;

use crate::{palette as c, SymbolMode, Workspace};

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
                .rounded_md()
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
                .child(div().flex_1().text_sm().text_color(c::text()).child(label))
                .child(
                    div()
                        .text_xs()
                        .text_color(c::text_placeholder())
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
                        .rounded_md()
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
                                        .text_sm()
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
                                            .text_xs()
                                            .text_color(c::text_placeholder())
                                            .child(dir),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child(lang.label),
                        )
                        .into_any_element()
                })
                .collect()
        };

        div()
            .absolute()
            .inset_0()
            .pt(px(46.))
            .flex()
            .items_start()
            .justify_center()
            .px_6()
            .bg(Hsla::from(rgb(0x000000)).opacity(0.28))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_quick_open(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(580.))
                    .max_w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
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
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Indexing workspace files…"),
                        )
                    })
                    .when(!self.quick_open_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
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
                    .rounded_md()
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
                            .text_xs()
                            .font_semibold()
                            .text_color(kind_color)
                            .child(sym.kind),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(c::text())
                            .truncate()
                            .child(sym.name.clone()),
                    )
                    .when_some(sym.container.clone(), |d, container| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .truncate()
                                .child(container),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(format!("{rel}:{line}")),
                    )
                    .into_any_element()
            })
            .collect();

        let mode_btn = |id: &'static str, label: &'static str, active: bool| {
            h_flex()
                .id(id)
                .px_2()
                .h(px(22.))
                .rounded_sm()
                .text_xs()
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

        div()
            .absolute()
            .inset_0()
            .pt(px(46.))
            .flex()
            .items_start()
            .justify_center()
            .px_6()
            .bg(Hsla::from(rgb(0x000000)).opacity(0.28))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_symbol_picker(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(620.))
                    .max_w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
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
                            .rounded_md()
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
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Querying language server symbols…"),
                        )
                    })
                    .when(!self.symbol_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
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

        div()
            .absolute()
            .inset_0()
            .pt(px(46.))
            .flex()
            .items_start()
            .justify_center()
            .px_6()
            .bg(Hsla::from(rgb(0x000000)).opacity(0.28))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_inline_edit(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(640.))
                    .max_w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::accent())
                    .bg(c::surface())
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
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("INLINE AI EDIT (Ctrl+K)"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(c::element())
                                    .text_xs()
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
                                .rounded_md()
                                .bg(c::editor_dark())
                                .border_1()
                                .border_color(c::border())
                                .font_family(crate::MONO)
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(snippet),
                        )
                    })
                    .child(
                        div()
                            .rounded_md()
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
                                    .text_xs()
                                    .text_color(c::text_placeholder())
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
        div()
            .absolute()
            .inset_0()
            .pt(px(46.))
            .flex()
            .items_start()
            .justify_center()
            .px_6()
            .bg(Hsla::from(rgb(0x000000)).opacity(0.28))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_goto_line(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(420.))
                    .max_w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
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
                                    .text_xs()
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
                            .rounded_md()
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
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(hint),
                    ),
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
                    .rounded_md()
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
                            .rounded_sm()
                            .bg(c::element())
                            .text_xs()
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
                            .text_xs()
                            .text_color(c::text())
                            .child(item.title.clone()),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .inset_0()
            .pt(px(58.))
            .flex()
            .items_start()
            .justify_center()
            .bg(Hsla::from(rgb(0x000000)).opacity(0.28))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(520.))
                    .max_w(px(640.))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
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
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("QUICK FIX & CODE ACTIONS (Ctrl+.) · Up/Down, Enter"),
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
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Querying language server code actions…"),
                        )
                    })
                    .when(!self.quick_fix_loading && rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No quick fixes or refactorings available at cursor."),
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
            )
            .into_any_element()
    }
}
