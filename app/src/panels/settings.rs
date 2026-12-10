//! Shell & IDE Settings panel (Themes, Icon Themes, Default Provider,
//! Tool Approvals, Languages & LSP Toolchains, Editor, Layout, Updates).
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use super::excerpt;
use crate::backend::Provider;
use crate::ui::UiStyled as _;
use crate::{palette as c, ViewKind, Workspace, MONO};

impl Workspace {
    /// Shell settings, persisted in the shared preferences profile.
    pub(crate) fn settings_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let installed = |provider: Provider| {
            self.provider_list
                .as_ref()
                .and_then(|list| list.iter().find(|info| info.id == provider))
                .map(|info| info.installed)
        };
        let backend_line = match &self.backend {
            crate::Backend::Starting => "Agent backend starting…".into(),
            crate::Backend::Ready { .. } => {
                format!("Agent backend ready · {}", self.active_provider().label())
            }
            crate::Backend::Failed(error) => format!("Agent backend failed: {error}"),
        };
        let provider_rows: Vec<AnyElement> = Provider::ALL
            .into_iter()
            .enumerate()
            .map(|(ix, provider)| {
                let selected = provider == self.provider;
                let presence = match installed(provider) {
                    Some(true) => provider.command().to_owned(),
                    Some(false) => provider.missing(),
                    None => "checking…".into(),
                };
                h_flex()
                    .id(("settings-provider", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(c::element_selected()))
                    .when(!selected, |d| d.hover(|s| s.bg(c::element_hover())))
                    .child(
                        Icon::new(if selected {
                            IconName::Check
                        } else {
                            IconName::Bot
                        })
                        .xsmall()
                        .text_color(if selected {
                            c::accent()
                        } else {
                            c::text_subtle()
                        }),
                    )
                    .child(div().w(px(110.)).text_body().child(provider.label()))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(presence),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_default_provider(provider, cx)),
                    )
                    .into_any_element()
            })
            .collect();
        let query = self
            .settings_query
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let show_theme = settings_section_matches(&query, "theme color dark light appearance");
        let show_icons = settings_section_matches(&query, "icon theme file icons appearance");
        let show_provider = settings_section_matches(
            &query,
            "default provider model conversation agent claude codex gemini",
        );
        let show_approvals =
            settings_section_matches(&query, "tool approvals yolo auto approve ask safety");
        let show_toolchains = settings_section_matches(
            &query,
            "languages lsp toolchains language server install rust python typescript",
        );
        let show_editor = settings_section_matches(
            &query,
            "editor lsp format on save soft wrap font size zoom tab size auto save indent",
        );
        let show_layout = settings_section_matches(
            &query,
            "layout sidebar width agent dock terminal height panel size",
        );
        let show_workspace =
            settings_section_matches(&query, "workspace folder branch git terminal");
        let show_updates = settings_section_matches(
            &query,
            "updates version github releases auto check download",
        );
        let show_backend = settings_section_matches(&query, "backend runner appearance json");
        let all_shortcuts = [
            ("Ctrl+P", "Quick Open File"),
            ("Ctrl+Shift+P", "Command Palette"),
            ("Ctrl+K", "Inline AI Edit"),
            ("Ctrl+L", "Attach Selection to Agent"),
            ("Ctrl+G", "Go to Line"),
            ("Ctrl+Shift+O", "File Symbols"),
            ("Ctrl+T", "Workspace Symbols"),
            ("Shift+F12", "Find All References"),
            ("Ctrl+Shift+Space", "Signature Help"),
            ("Ctrl+Shift+M", "Problems Panel"),
            ("Ctrl+Shift+F", "Search Workspace"),
            ("Ctrl+Shift+G", "Git Diff & Commit"),
            ("Ctrl+Shift+V", "Split Preview"),
            ("Ctrl+\\", "Split Editor"),
            ("Ctrl+Shift+T", "Reopen Closed Tab"),
            ("Ctrl+`", "Toggle Terminal"),
            ("Ctrl+,", "Open Settings"),
            ("Shift+Enter", "Run Notebook Cell"),
        ];
        let shortcuts_section_hit =
            settings_section_matches(&query, "keyboard shortcuts keybindings hotkeys");
        let visible_shortcuts: Vec<(&'static str, &'static str)> = all_shortcuts
            .into_iter()
            .filter(|(keys, desc)| {
                query.is_empty()
                    || shortcuts_section_hit
                    || keys.to_ascii_lowercase().contains(&query)
                    || desc.to_ascii_lowercase().contains(&query)
            })
            .collect();
        let show_shortcuts = !visible_shortcuts.is_empty();
        let any_section = show_theme
            || show_icons
            || show_provider
            || show_approvals
            || show_toolchains
            || show_editor
            || show_layout
            || show_workspace
            || show_updates
            || show_shortcuts
            || show_backend;

        let search_bar = h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(c::border())
            .bg(c::surface())
            .child(
                h_flex()
                    .flex_1()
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
                            Textarea::new(&self.settings_query)
                                .appearance(false)
                                .bordered(false),
                        ),
                    )
                    .when(!query.is_empty(), |d| {
                        d.child(
                            Button::new("settings-search-clear")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip("Clear filter")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.settings_query
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                    cx.notify();
                                })),
                        )
                    }),
            );

        let section = |title: &'static str| {
            div()
                .pt_3()
                .text_meta()
                .font_semibold()
                .text_color(c::text_muted())
                .child(title)
        };
        let mut body = v_flex()
            .id("settings-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_1p5();
        if !any_section {
            body = body.child(
                div()
                    .py_6()
                    .text_meta()
                    .text_color(c::text_muted())
                    .child(format!("No settings match \"{query}\".")),
            );
        }
        if show_theme {
            body = body.child(section("THEME")).child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(c::AppTheme::ALL.iter().enumerate().map(|(ix, &theme)| {
                        let active = self.custom_theme_id.is_none() && self.theme == theme;
                        let swatches = c::preview_swatches(theme);
                        h_flex()
                            .id(("settings-theme", ix))
                            .px_2p5()
                            .py_1()
                            .gap_1p5()
                            .radius_control()
                            .border_1()
                            .border_color(if active {
                                c::accent()
                            } else {
                                c::border_strong()
                            })
                            .bg(if active {
                                c::element_selected()
                            } else {
                                c::surface()
                            })
                            .cursor_pointer()
                            .text_meta()
                            .text_color(c::text())
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_theme(theme, cx);
                            }))
                            .child(h_flex().gap_0p5().children(swatches.into_iter().map(|hex| {
                                div()
                                    .size(px(8.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .bg(rgb(hex))
                            })))
                            .child(theme.label())
                    }))
                    .children(
                        self.installed_extensions
                            .iter()
                            .filter(|ext| ext.enabled)
                            .flat_map(|ext| ext.themes.iter())
                            .enumerate()
                            .map(|(ix, theme)| {
                                let tid = theme.id.clone();
                                let active = self.custom_theme_id.as_deref() == Some(tid.as_str());
                                let swatches = [
                                    theme.palette.bg,
                                    theme.palette.surface,
                                    theme.palette.accent,
                                    theme.palette.green,
                                ];
                                h_flex()
                                    .id(("settings-ext-theme", ix))
                                    .px_2p5()
                                    .py_1()
                                    .gap_1p5()
                                    .radius_control()
                                    .border_1()
                                    .border_color(if active {
                                        c::accent()
                                    } else {
                                        c::border_strong()
                                    })
                                    .bg(if active {
                                        c::element_selected()
                                    } else {
                                        c::surface()
                                    })
                                    .cursor_pointer()
                                    .text_meta()
                                    .text_color(c::text())
                                    .hover(|s| s.bg(c::element_hover()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_custom_theme(tid.clone(), cx);
                                    }))
                                    .child(h_flex().gap_0p5().children(swatches.into_iter().map(
                                        |hex| {
                                            div()
                                                .size(px(8.))
                                                .rounded_full()
                                                .border_1()
                                                .border_color(c::border_strong())
                                                .bg(rgb(hex))
                                        },
                                    )))
                                    .child(theme.name.clone())
                            }),
                    )
                    .child(
                        Button::new("settings-browse-themes")
                            .ghost()
                            .small()
                            .icon(IconName::Globe)
                            .label("Browse Zed / VS Code Themes…")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_view(ViewKind::Extensions, cx);
                            })),
                    ),
            );
        }
        if show_icons {
            body = body.child(section("ICON THEME")).child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child({
                        let active = self.icon_theme_id.is_none();
                        let btn = Button::new("settings-icon-default")
                            .small()
                            .label("Default Icons");
                        let btn = if active { btn.primary() } else { btn };
                        btn.on_click(cx.listener(|this, _, _, cx| {
                            this.set_icon_theme(None, cx);
                        }))
                    })
                    .children(
                        self.installed_extensions
                            .iter()
                            .filter(|ext| ext.enabled)
                            .flat_map(|ext| ext.icon_themes.iter())
                            .enumerate()
                            .map(|(ix, theme)| {
                                let tid = theme.id.clone();
                                let active = self.icon_theme_id.as_deref() == Some(tid.as_str());
                                let btn = Button::new(("settings-ext-icon-theme", ix))
                                    .small()
                                    .label(theme.name.clone());
                                let btn = if active { btn.primary() } else { btn };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_icon_theme(Some(tid.clone()), cx);
                                }))
                            }),
                    ),
            );
        }
        if show_provider {
            body = body
                .child(section("DEFAULT PROVIDER FOR NEW CONVERSATIONS"))
                .child(div().text_meta().text_color(c::text_subtle()).child("Saved immediately. The open conversation keeps its provider — use the composer's provider menu to start one on another."))
                .children(provider_rows);
        }
        if show_approvals {
            body = body.child(section("TOOL APPROVALS")).child(
                h_flex()
                    .gap_2()
                    .child({
                        let button = Button::new("settings-ask")
                            .small()
                            .label("Ask before tools");
                        let button = if self.yolo { button } else { button.primary() };
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.yolo = false;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    })
                    .child({
                        let button = Button::new("settings-auto")
                            .small()
                            .label("Auto-approve tools");
                        let button = if self.yolo { button.primary() } else { button };
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.yolo = true;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    }),
            );
        }
        if show_toolchains {
            body = body
                .child(section("LANGUAGES & LSP TOOLCHAINS"))
                .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(
                                "Auto-detects project languages (Roblox Luau, Rust, TS/JS, Python, Go, C/C++, Zig, C#) and installs LSP servers + Roblox type definitions into Velum's managed tools folder.",
                            ),
                    )
                    .child(
                        Button::new("toolchains-rescan")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label("Rescan")
                            .on_click(cx.listener(|this, _, _, cx| this.scan_toolchains(cx))),
                    )
                    .when(
                        self.toolchains
                            .iter()
                            .any(|t| t.detected_in_workspace && !t.is_installed()),
                        |row| {
                            row.child(
                                Button::new("toolchains-install-all")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("Install Detected")
                                    .disabled(!self.toolchain_installing.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_all_detected_toolchains(cx);
                                    })),
                            )
                        },
                    ),
            )
            .when_some(self.toolchain_notice.clone(), |d, (msg, is_err)| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .radius_control()
                        .bg(c::surface())
                        .border_1()
                        .border_color(if is_err { c::red() } else { c::green() })
                        .text_meta()
                        .text_color(if is_err { c::red() } else { c::green() })
                        .child(msg),
                )
            })
            .children(self.toolchains.iter().enumerate().map(|(ix, tc)| {
                let key = tc.spec.key.to_owned();
                let installing = self.toolchain_installing.contains(tc.spec.key);
                let installed = tc.is_installed();
                let (icon, color) = if installed {
                    (IconName::CircleCheck, c::green())
                } else if tc.detected_in_workspace {
                    (IconName::TriangleAlert, c::yellow())
                } else {
                    (IconName::Info, c::text_subtle())
                };
                h_flex()
                    .id(("toolchain-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if tc.detected_in_workspace && !installed {
                        c::yellow()
                    } else {
                        c::border()
                    })
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_body()
                                            .font_medium()
                                            .text_color(c::text())
                                            .child(tc.spec.name),
                                    )
                                    .child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_subtle())
                                            .child(tc.spec.server_name),
                                    )
                                    .when(tc.detected_in_workspace, |r| {
                                        r.child(
                                            div()
                                                .px_1p5()
                                                .rounded_full()
                                                .bg(c::element_selected())
                                                .text_meta()
                                                .text_color(c::accent())
                                                .child("Detected"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .truncate()
                                    .child(tc.detail.clone()),
                            ),
                    )
                    .child({
                        let label = if installing {
                            "Installing…"
                        } else if installed {
                            "Reinstall"
                        } else {
                            "Install"
                        };
                        let btn = Button::new(("toolchain-install", ix))
                            .xsmall()
                            .label(label)
                            .disabled(installing);
                        let btn = if !installed && tc.detected_in_workspace {
                            btn.primary()
                        } else {
                            btn.ghost()
                        };
                        btn.on_click(cx.listener(move |this, _, _, cx| {
                            this.install_toolchain(key.clone(), cx);
                        }))
                    })
                    .into_any_element()
            }));
        }
        if show_editor {
            body = body.child(section("EDITOR & LSP")).child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child({
                        let btn = Button::new("settings-format-on-save").small().label(
                            if self.format_on_save {
                                "Format on Save: On"
                            } else {
                                "Format on Save: Off"
                            },
                        );
                        let btn = if self.format_on_save {
                            btn.primary()
                        } else {
                            btn
                        };
                        btn.on_click(cx.listener(|this, _, _, cx| {
                            this.format_on_save = !this.format_on_save;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    })
                    .child(
                        Button::new("settings-split-editor")
                            .small()
                            .label(if self.editor_split_open {
                                "Split Editor: Open"
                            } else {
                                "Split Editor: Closed"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_split_editor(window, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-soft-wrap")
                            .small()
                            .label(if self.soft_wrap {
                                "Soft Wrap: On"
                            } else {
                                "Soft Wrap: Off"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_soft_wrap(window, cx);
                            })),
                    )
                    .child({
                        let btn =
                            Button::new("settings-auto-save")
                                .small()
                                .label(if self.auto_save {
                                    "Auto-Save: On"
                                } else {
                                    "Auto-Save: Off"
                                });
                        let btn = if self.auto_save { btn.primary() } else { btn };
                        btn.on_click(cx.listener(|this, _, _, cx| {
                            this.auto_save = !this.auto_save;
                            let auto_save = this.auto_save;
                            this.editor.update(cx, |e, _| e.set_auto_save(auto_save));
                            this.editor_split
                                .update(cx, |e, _| e.set_auto_save(auto_save));
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    })
                    .child(
                        Button::new("settings-tab-size")
                            .small()
                            .label(format!("Tab Size: {}", self.tab_size))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tab_size = if this.tab_size == 2 { 4 } else { 2 };
                                let tab_size = this.tab_size;
                                this.editor.update(cx, |e, _| e.set_tab_size(tab_size));
                                this.editor_split
                                    .update(cx, |e, _| e.set_tab_size(tab_size));
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("settings-font-dec")
                            .small()
                            .label("A-")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_editor_font(-1., false, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-font-reset")
                            .small()
                            .label(format!("{}px", self.editor_font_size.round() as i32))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_editor_font(0., true, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-font-inc")
                            .small()
                            .label("A+")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_editor_font(1., false, cx);
                            })),
                    ),
            );
        }
        if show_layout {
            let sidebar_w = self.sidebar_width.round() as i32;
            let agent_w = self.agent_width.round() as i32;
            let term_h = self.terminal_height.round() as i32;
            let stepper = |label: &'static str, value: i32, dec_btn: Button, inc_btn: Button| {
                h_flex()
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py_0p5()
                    .radius_control()
                    .border_1()
                    .border_color(c::border())
                    .bg(c::surface())
                    .text_meta()
                    .child(div().text_color(c::text_muted()).child(label))
                    .child(dec_btn)
                    .child(div().font_family(MONO).child(format!("{value}px")))
                    .child(inc_btn)
            };
            body = body.child(section("LAYOUT")).child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("settings-sidebar")
                            .small()
                            .label(if self.sidebar_open {
                                "Sidebar shown"
                            } else {
                                "Sidebar hidden"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_open = !this.sidebar_open;
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                    )
                    .child(stepper(
                        "Sidebar",
                        sidebar_w,
                        Button::new("layout-sidebar-dec")
                            .ghost()
                            .xsmall()
                            .label("−")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_width = (this.sidebar_width - 20.).clamp(180., 480.);
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                        Button::new("layout-sidebar-inc")
                            .ghost()
                            .xsmall()
                            .label("+")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_width = (this.sidebar_width + 20.).clamp(180., 480.);
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                    ))
                    .child(stepper(
                        "Agent",
                        agent_w,
                        Button::new("layout-agent-dec")
                            .ghost()
                            .xsmall()
                            .label("−")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.agent_width = (this.agent_width - 20.).clamp(280., 780.);
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                        Button::new("layout-agent-inc")
                            .ghost()
                            .xsmall()
                            .label("+")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.agent_width = (this.agent_width + 20.).clamp(280., 780.);
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                    ))
                    .child(stepper(
                        "Terminal",
                        term_h,
                        Button::new("layout-term-dec")
                            .ghost()
                            .xsmall()
                            .label("−")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.terminal_height =
                                    (this.terminal_height - 20.).clamp(140., 760.);
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                        Button::new("layout-term-inc")
                            .ghost()
                            .xsmall()
                            .label("+")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.terminal_height =
                                    (this.terminal_height + 20.).clamp(140., 760.);
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                    ))
                    .child(
                        Button::new("layout-reset-sizes")
                            .small()
                            .label("Reset sizes")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_width = 250.;
                                this.agent_width = 430.;
                                this.terminal_height = 280.;
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                    ),
            );
        }
        if show_workspace {
            let branch_text = if self.branch.is_empty() {
                "Not a git repository (or detached HEAD).".into()
            } else {
                format!("Branch: {}", self.branch)
            };
            body = body
                .child(section("WORKSPACE"))
                .child(
                    div()
                        .text_meta()
                        .text_color(c::text_muted())
                        .child(self.workspace_path()),
                )
                .child(
                    div()
                        .text_meta()
                        .text_color(c::text_subtle())
                        .child(branch_text),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("settings-open-folder")
                                .small()
                                .label("Open folder")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.open_workspace_folder(cx)),
                                ),
                        )
                        .child(
                            Button::new("settings-open-terminal")
                                .small()
                                .label("Open terminal")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_terminal(window, cx)
                                })),
                        ),
                );
        }
        if show_updates {
            body = body
                .child(section("UPDATES & VERSION"))
                .child(div().text_meta().text_color(c::text_muted()).child(format!(
                    "VelumCode 2.0 · v{} · github.com/{}",
                    crate::updater::CURRENT_VERSION,
                    crate::updater::REPO_SLUG
                )))
                .child({
                    let (status_line, status_color) = match &self.update_state {
                        crate::updater::UpdateState::Idle => (
                            "Automatic GitHub Release checks run on startup.".to_owned(),
                            c::text_subtle(),
                        ),
                        crate::updater::UpdateState::Checking => (
                            "Checking GitHub Releases for updates…".to_owned(),
                            c::accent(),
                        ),
                        crate::updater::UpdateState::UpToDate { latest: Some(v) } => (
                            format!("You're up to date (latest release: v{v})."),
                            c::green(),
                        ),
                        crate::updater::UpdateState::UpToDate { latest: None } => (
                            format!(
                                "You're on v{} (no newer GitHub release published yet).",
                                crate::updater::CURRENT_VERSION
                            ),
                            c::green(),
                        ),
                        crate::updater::UpdateState::Available(info) => {
                            let size = info
                                .size_bytes
                                .map(|b| format!(" · {}", crate::updater::format_size(b)))
                                .unwrap_or_default();
                            let verified = if info.sha256.is_some() {
                                " · SHA-256 verified"
                            } else {
                                ""
                            };
                            (
                                format!("Update v{} available{size}{verified}", info.version),
                                c::green(),
                            )
                        }
                        crate::updater::UpdateState::Downloading { version } => (
                            format!(
                                "Downloading VelumCode v{version} installer & verifying SHA-256…"
                            ),
                            c::accent(),
                        ),
                        crate::updater::UpdateState::Installing { version } => (
                            format!("Launching silent upgrade to v{version} — restarting…"),
                            c::accent(),
                        ),
                        crate::updater::UpdateState::Error(err) => (err.clone(), c::red()),
                    };
                    let release_notes = match &self.update_state {
                        crate::updater::UpdateState::Available(info) if !info.notes.is_empty() => {
                            Some(excerpt(&info.notes, 280))
                        }
                        _ => None,
                    };
                    let available_version = match &self.update_state {
                        crate::updater::UpdateState::Available(info) => Some(info.version.clone()),
                        _ => None,
                    };
                    let release_url = match &self.update_state {
                        crate::updater::UpdateState::Available(info) => info.release_url.clone(),
                        _ => crate::updater::RELEASES_PAGE_URL.to_owned(),
                    };
                    let busy = matches!(
                        self.update_state,
                        crate::updater::UpdateState::Checking
                            | crate::updater::UpdateState::Downloading { .. }
                            | crate::updater::UpdateState::Installing { .. }
                    );
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_meta()
                                .text_color(status_color)
                                .child(status_line),
                        )
                        .when_some(release_notes, |d, notes| {
                            d.child(
                                div()
                                    .radius_control()
                                    .border_1()
                                    .border_color(c::border())
                                    .bg(c::surface())
                                    .px_2p5()
                                    .py_2()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(notes),
                            )
                        })
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    Button::new("settings-auto-updates")
                                        .small()
                                        .label(if self.auto_check_updates {
                                            "Auto-check on startup: On"
                                        } else {
                                            "Auto-check on startup: Off"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.auto_check_updates = !this.auto_check_updates;
                                            this.save_shell_preferences();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("settings-check-updates")
                                        .small()
                                        .disabled(busy)
                                        .label(
                                            if matches!(
                                                self.update_state,
                                                crate::updater::UpdateState::Checking
                                            ) {
                                                "Checking…"
                                            } else {
                                                "Check for Updates"
                                            },
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.check_for_updates(true, cx);
                                        })),
                                )
                                .when_some(available_version, |d, ver| {
                                    d.child(
                                        Button::new("settings-install-update")
                                            .small()
                                            .primary()
                                            .label(format!("Download & Install v{ver}"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.install_available_update(cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("settings-open-releases")
                                        .small()
                                        .label("GitHub Releases")
                                        .on_click(move |_, _, _| {
                                            crate::updater::open_releases_page(&release_url);
                                        }),
                                ),
                        )
                });
        }
        if show_shortcuts {
            body = body.child(section("KEYBOARD SHORTCUTS")).child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(visible_shortcuts.into_iter().map(|(keys, desc)| {
                        h_flex()
                            .gap_1p5()
                            .px_2()
                            .py_1()
                            .radius_control()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .text_meta()
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .radius_control()
                                    .bg(c::element())
                                    .font_family(MONO)
                                    .text_color(c::accent())
                                    .child(keys),
                            )
                            .child(div().text_color(c::text_muted()).child(desc))
                    })),
            );
        }
        if show_backend {
            body = body
                .child(section("BACKEND"))
                .child(div().text_meta().text_color(c::text_muted()).child(backend_line))
                .child(div().text_meta().text_color(c::text_subtle()).child("Shell settings live under settings.gpui in appearance.json, shared with the WebView app."));
        }
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .child(search_bar)
            .child(body)
            .into_any_element();
        self.panel_frame("Settings", content, cx)
    }
}

/// Multi-word substring matcher for Settings section filtering.
fn settings_section_matches(query: &str, keywords: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    query.split_whitespace().all(|word| keywords.contains(word))
}

#[cfg(test)]
mod tests {
    use super::settings_section_matches;

    #[test]
    fn filters_settings_sections_by_multi_word_query() {
        assert!(settings_section_matches("", "theme color"));
        assert!(settings_section_matches(
            "font zoom",
            "editor lsp format on save soft wrap font size zoom"
        ));
        assert!(!settings_section_matches(
            "font git",
            "editor lsp format on save soft wrap font size zoom"
        ));
    }
}
