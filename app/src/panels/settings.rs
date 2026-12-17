//! Shell & IDE Settings panel — clean 2-pane workspace with grouped left navigation rail,
//! cross-category instant search, collapsible AI provider rows, and hairline-divided setting cards.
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
use crate::workspace::{ActiveOAuthFlow, OAuthTarget};
use crate::{palette as c, SettingsCategory, ViewKind, Workspace, MONO};

/// Category icon for the Settings left navigation rail.
fn category_icon(cat: SettingsCategory) -> IconName {
    match cat {
        SettingsCategory::Appearance => IconName::Sun,
        SettingsCategory::EditorLsp => IconName::FileText,
        SettingsCategory::Shortcuts => IconName::LayoutDashboard,
        SettingsCategory::ProvidersAuth => IconName::Bot,
        SettingsCategory::ToolsMcp => IconName::Settings2,
        SettingsCategory::Gateways => IconName::Inbox,
        SettingsCategory::RemoteAccess => IconName::Globe,
        SettingsCategory::Toolchains => IconName::Cpu,
        SettingsCategory::WorkspaceUpdates => IconName::Folder,
    }
}

/// Crisp surface card with an optional title header + hairline-divided child rows.
fn setting_card(
    title: &'static str,
    subtitle: Option<&'static str>,
    header_action: Option<AnyElement>,
    rows: Vec<AnyElement>,
) -> AnyElement {
    let mut card = v_flex()
        .radius_surface()
        .bg(c::surface())
        .border_1()
        .border_color(c::border())
        .overflow_hidden()
        .child(
            h_flex()
                .px_3p5()
                .py_2p5()
                .gap_3()
                .items_center()
                .bg(c::panel())
                .border_b_1()
                .border_color(c::border())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_label()
                                .font_semibold()
                                .text_color(c::text())
                                .child(title),
                        )
                        .when_some(subtitle, |col, sub| {
                            col.child(div().text_meta().text_color(c::text_subtle()).child(sub))
                        }),
                )
                .when_some(header_action, |row, action| row.child(action)),
        );

    for (ix, row_el) in rows.into_iter().enumerate() {
        let mut wrapper = div().w_full();
        if ix > 0 {
            wrapper = wrapper.border_t_1().border_color(c::border());
        }
        card = card.child(wrapper.child(row_el));
    }

    card.into_any_element()
}

/// Standard horizontal setting row: title + description on the left, control on the right.
fn setting_row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    control: AnyElement,
) -> AnyElement {
    h_flex()
        .px_3p5()
        .py_2p5()
        .gap_4()
        .items_center()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_label()
                        .font_medium()
                        .text_color(c::text())
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_meta()
                        .text_color(c::text_subtle())
                        .child(description.into()),
                ),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// Compact pill toggle control (`On` / `Off` with accent dot).
fn toggle_pill(
    id: impl Into<ElementId>,
    on: bool,
    on_label: &'static str,
    off_label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    h_flex()
        .id(id)
        .px_2p5()
        .py_1()
        .gap_1p5()
        .items_center()
        .radius_control()
        .border_1()
        .border_color(if on { c::accent() } else { c::border_strong() })
        .bg(if on { c::element_selected() } else { c::bg() })
        .cursor_pointer()
        .hover(|s| s.bg(c::element_hover()))
        .on_click(on_click)
        .child(div().size(px(7.)).rounded_full().bg(if on {
            c::accent()
        } else {
            c::text_subtle()
        }))
        .child(
            div()
                .text_meta()
                .font_medium()
                .text_color(if on { c::text() } else { c::text_muted() })
                .child(if on { on_label } else { off_label }),
        )
        .into_any_element()
}

/// Compact `− 250px +` pixel stepper control.
fn value_stepper(value_text: String, dec_btn: Button, inc_btn: Button) -> AnyElement {
    h_flex()
        .gap_0p5()
        .items_center()
        .px_1()
        .py_0p5()
        .radius_control()
        .border_1()
        .border_color(c::border_strong())
        .bg(c::bg())
        .child(dec_btn)
        .child(
            div()
                .px_2()
                .font_family(MONO)
                .text_meta()
                .text_color(c::text())
                .child(value_text),
        )
        .child(inc_btn)
        .into_any_element()
}

impl Workspace {
    /// Shell settings, persisted in the shared preferences profile.
    pub(crate) fn settings_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let installed = |provider: Provider| {
            self.provider_list
                .as_ref()
                .and_then(|list| list.iter().find(|info| info.id == provider))
                .map(|info| info.installed)
        };
        let installed_count = Provider::ALL
            .into_iter()
            .filter(|&p| installed(p) == Some(true))
            .count();
        let missing_detected_lsp_count = self
            .toolchains
            .iter()
            .filter(|t| t.detected_in_workspace && !t.is_installed())
            .count();
        let update_available =
            matches!(self.update_state, crate::updater::UpdateState::Available(_));
        let remote_active = self.remote_active_badge().is_some();
        let mcp_ready = self
            .tools_status
            .as_ref()
            .and_then(|s| s["ready"].as_bool())
            .unwrap_or(false);
        let gateways_count = match &self.backend {
            crate::Backend::Ready { app, .. } => {
                let snap = crate::backend::gateways_snapshot(app);
                snap.gateways.len() + snap.webhooks.len()
            }
            _ => 0,
        };

        let (backend_line, backend_ok) = match &self.backend {
            crate::Backend::Starting => ("Agent backend starting…".into(), false),
            crate::Backend::Ready { .. } => (
                format!("Backend ready · {}", self.active_provider().label()),
                true,
            ),
            crate::Backend::Failed(error) => (format!("Backend error: {error}"), false),
        };

        let query = self
            .settings_query
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let searching = !query.is_empty();
        let active_cat = self.settings_category;

        let show_providers = settings_section_visible(
            active_cat,
            SettingsCategory::ProvidersAuth,
            &query,
            "provider providers auth authentication login sign in oauth api key account claude codex hermes portal antigravity subq muse opencode mimo bonsai sillytavern default model",
        );
        let show_integrations = settings_section_visible(
            active_cat,
            SettingsCategory::ProvidersAuth,
            &query,
            "github pat token personal access token cli colab google oauth integrations credentials",
        );
        let show_approvals = settings_section_visible(
            active_cat,
            SettingsCategory::ToolsMcp,
            &query,
            "tool approvals yolo auto approve ask safety permission mcp",
        );
        let show_tools_mcp = settings_section_visible(
            active_cat,
            SettingsCategory::ToolsMcp,
            &query,
            "mcp agent tools bridge browser screenshot native desktop control swarm permissions diagnostics workspace access probe gojo roblox forge blender cad colab vault delete deferred",
        );
        let show_gateways = settings_section_visible(
            active_cat,
            SettingsCategory::Gateways,
            &query,
            "gateway gateways omnichannel messaging email gmail outlook inbox discord slack telegram webhook webhooks inbound curl bearer",
        );
        let show_remote = settings_section_visible(
            active_cat,
            SettingsCategory::RemoteAccess,
            &query,
            "remote mobile phone tablet companion lan wifi tailscale tunnel cloudflare usb adb pair device qr",
        );
        let show_theme = settings_section_visible(
            active_cat,
            SettingsCategory::Appearance,
            &query,
            "theme color dark light appearance palette swatches",
        );
        let show_icons = settings_section_visible(
            active_cat,
            SettingsCategory::Appearance,
            &query,
            "icon theme file icons appearance",
        );
        let show_toolchains = settings_section_visible(
            active_cat,
            SettingsCategory::Toolchains,
            &query,
            "languages lsp toolchains language server install rust python typescript luau roblox go zig wgsl webgpu",
        );
        let show_editor = settings_section_visible(
            active_cat,
            SettingsCategory::EditorLsp,
            &query,
            "editor lsp format on save soft wrap font size zoom tab size auto save indent",
        );
        let show_layout = settings_section_visible(
            active_cat,
            SettingsCategory::EditorLsp,
            &query,
            "layout sidebar width agent dock terminal height panel size",
        );
        let show_workspace = settings_section_visible(
            active_cat,
            SettingsCategory::WorkspaceUpdates,
            &query,
            "workspace folder branch git terminal",
        );
        let show_updates = settings_section_visible(
            active_cat,
            SettingsCategory::WorkspaceUpdates,
            &query,
            "updates version github releases auto check download ed25519",
        );
        let show_backend = settings_section_visible(
            active_cat,
            SettingsCategory::WorkspaceUpdates,
            &query,
            "backend runner appearance json storage runtime",
        );

        let shortcut_groups: [(&'static str, &[(&'static str, &'static str)]); 4] = [
            (
                "Navigation & Search",
                &[
                    ("Quick Open File", "Ctrl+P"),
                    ("Command Palette", "Ctrl+Shift+P"),
                    ("Search Workspace", "Ctrl+Shift+F"),
                    ("Replace in Workspace", "Ctrl+Shift+H"),
                    ("Go to Line", "Ctrl+G"),
                    ("Go to Definition", "F12"),
                    ("Find All References", "Shift+F12"),
                    ("File Symbols", "Ctrl+Shift+O"),
                    ("Workspace Symbols", "Ctrl+T"),
                    ("Next / Previous Problem", "F8 / Shift+F8"),
                    ("Next / Previous Git Hunk", "Alt+F5 / Shift+Alt+F5"),
                ],
            ),
            (
                "Editor & Code",
                &[
                    ("Save File", "Ctrl+S"),
                    ("Save All Files", "Ctrl+Shift+S"),
                    ("Format Document", "Shift+Alt+F"),
                    ("Rename Symbol", "F2"),
                    ("Quick Fix / Code Action", "Ctrl+."),
                    ("Signature Help", "Ctrl+Shift+Space"),
                    ("Toggle Line Comment", "Ctrl+/"),
                    ("Toggle Soft Wrap", "Alt+Z"),
                    ("Move Line Up / Down", "Alt+Up / Alt+Down"),
                    ("Duplicate Line", "Shift+Alt+Down"),
                    ("Delete Line", "Ctrl+Shift+K"),
                    ("Select Next Occurrence", "Ctrl+D"),
                    ("Run Notebook Cell", "Shift+Enter"),
                ],
            ),
            (
                "Tabs, Layout & Zoom",
                &[
                    ("Split Editor", "Ctrl+\\"),
                    ("Split Preview / GPU Viewport", "Ctrl+Shift+V"),
                    ("Next / Previous Editor Tab", "Ctrl+Tab / Ctrl+Shift+Tab"),
                    ("Close Editor Tab", "Ctrl+W"),
                    ("Reopen Closed Tab", "Ctrl+Shift+T"),
                    ("Toggle Sidebar", "Ctrl+B"),
                    ("Toggle Agent Dock", "Ctrl+Shift+A"),
                    ("Zoom In / Out / Reset", "Ctrl+= / Ctrl+- / Ctrl+0"),
                    ("Switch Workspace", "Ctrl+Alt+O"),
                ],
            ),
            (
                "Panels & AI",
                &[
                    ("New Agent Chat", "Ctrl+N"),
                    ("Inline AI Edit", "Ctrl+K"),
                    ("Attach Selection to Agent", "Ctrl+L"),
                    ("Toggle Terminal", "Ctrl+`"),
                    ("New Terminal Tab", "Ctrl+Shift+`"),
                    ("Problems Panel", "Ctrl+Shift+M"),
                    ("Git Diff & Commit", "Ctrl+Shift+G"),
                    ("Extensions Marketplace", "Ctrl+Shift+X"),
                    ("Open Settings", "Ctrl+,"),
                ],
            ),
        ];

        let shortcuts_section_hit =
            settings_section_matches(&query, "keyboard shortcuts keybindings hotkeys");
        let filtered_shortcut_groups: Vec<(&'static str, Vec<(&'static str, &'static str)>)> =
            shortcut_groups
                .into_iter()
                .filter_map(|(group_name, items)| {
                    let matched: Vec<(&'static str, &'static str)> = items
                        .iter()
                        .copied()
                        .filter(|(desc, keys)| {
                            query.is_empty()
                                || shortcuts_section_hit
                                || keys.to_ascii_lowercase().contains(&query)
                                || desc.to_ascii_lowercase().contains(&query)
                        })
                        .collect();
                    if matched.is_empty() {
                        None
                    } else {
                        Some((group_name, matched))
                    }
                })
                .collect();
        let show_shortcuts = if query.is_empty() {
            active_cat == SettingsCategory::Shortcuts
        } else {
            !filtered_shortcut_groups.is_empty()
        };

        let any_section = show_providers
            || show_integrations
            || show_approvals
            || show_tools_mcp
            || show_gateways
            || show_remote
            || show_theme
            || show_icons
            || show_toolchains
            || show_editor
            || show_layout
            || show_workspace
            || show_updates
            || show_shortcuts
            || show_backend;

        // ── Left Navigation Rail ────────────────────────────────────────────
        let mut nav_list = v_flex()
            .id("settings-nav-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_2()
            .py_2()
            .gap_3();

        for (group_title, cats) in SettingsCategory::GROUPS {
            let mut group_col = v_flex().gap_0p5().child(
                div()
                    .px_2()
                    .pb_1()
                    .text_caption()
                    .font_semibold()
                    .text_color(c::text_subtle())
                    .child(group_title),
            );

            for &cat in cats {
                let active = !searching && active_cat == cat;
                let badge: Option<AnyElement> = match cat {
                    SettingsCategory::ProvidersAuth => Some(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(if active { c::bg() } else { c::element() })
                            .font_family(MONO)
                            .text_caption()
                            .text_color(c::text_subtle())
                            .child(format!("{installed_count}/{}", Provider::ALL.len()))
                            .into_any_element(),
                    ),
                    SettingsCategory::ToolsMcp if mcp_ready => Some(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(c::green())
                            .into_any_element(),
                    ),
                    SettingsCategory::Gateways if gateways_count > 0 => Some(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(if active { c::bg() } else { c::element() })
                            .font_family(MONO)
                            .text_caption()
                            .text_color(c::text_subtle())
                            .child(format!("{gateways_count}"))
                            .into_any_element(),
                    ),
                    SettingsCategory::RemoteAccess if remote_active => Some(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(c::green())
                            .into_any_element(),
                    ),
                    SettingsCategory::Toolchains if missing_detected_lsp_count > 0 => Some(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::yellow())
                            .font_family(MONO)
                            .text_caption()
                            .text_color(c::yellow())
                            .child(format!("{missing_detected_lsp_count}")),
                    )
                    .map(|el| el.into_any_element()),
                    SettingsCategory::WorkspaceUpdates if update_available => Some(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::green())
                            .text_caption()
                            .text_color(c::green())
                            .child("New")
                            .into_any_element(),
                    ),
                    _ => None,
                };

                group_col = group_col.child(
                    h_flex()
                        .id(("settings-nav", cat as usize))
                        .row()
                        .px_2()
                        .gap_2()
                        .items_center()
                        .radius_control()
                        .bg(if active {
                            c::element_selected()
                        } else {
                            gpui::transparent_black()
                        })
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(if active {
                                c::element_selected()
                            } else {
                                c::element_hover()
                            })
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.settings_category = cat;
                            if !this.settings_query.read(cx).value().is_empty() {
                                this.settings_query
                                    .update(cx, |s, cx| s.set_value("", window, cx));
                            }
                            if cat == SettingsCategory::ProvidersAuth {
                                this.refresh_provider_auth(cx);
                            } else if cat == SettingsCategory::ToolsMcp {
                                this.refresh_agent_tools(cx);
                            } else if cat == SettingsCategory::Gateways {
                                this.sync_remote_snapshot(cx);
                            } else if cat == SettingsCategory::RemoteAccess {
                                this.refresh_remote_status(cx);
                            }
                            cx.notify();
                        }))
                        .child(
                            Icon::new(category_icon(cat))
                                .xsmall()
                                .text_color(if active {
                                    c::accent()
                                } else {
                                    c::text_subtle()
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_label()
                                .font_medium()
                                .text_color(if active { c::text() } else { c::text_muted() })
                                .child(cat.label()),
                        )
                        .when_some(badge, |r, b| r.child(b)),
                );
            }
            nav_list = nav_list.child(group_col);
        }

        let sidebar = v_flex()
            .flex_none()
            .w(px(224.))
            .h_full()
            .bg(c::panel())
            .border_r_1()
            .border_color(c::border())
            // Search input pinned at top of rail
            .child(
                div()
                    .flex_none()
                    .p_2p5()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .gap_1p5()
                            .px_2()
                            .py_0p5()
                            .items_center()
                            .radius_control()
                            .border_1()
                            .border_color(if searching {
                                c::accent()
                            } else {
                                c::border_strong()
                            })
                            .bg(c::bg())
                            .child(
                                Icon::new(IconName::Search)
                                    .xsmall()
                                    .text_color(if searching {
                                        c::accent()
                                    } else {
                                        c::text_subtle()
                                    }),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Textarea::new(&self.settings_query)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            )
                            .when(searching, |d| {
                                d.child(
                                    Button::new("settings-search-clear")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .tooltip("Clear search")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.settings_query
                                                .update(cx, |s, cx| s.set_value("", window, cx));
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            .child(nav_list)
            // Subtle bottom status footer
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .border_t_1()
                    .border_color(c::border())
                    .child(div().size(px(6.)).rounded_full().bg(if backend_ok {
                        c::green()
                    } else {
                        c::yellow()
                    }))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .child(format!("VelumCode v{}", crate::updater::CURRENT_VERSION)),
                    ),
            );

        // ── Right Content Column ────────────────────────────────────────────
        let mut column = v_flex()
            .w_full()
            .max_w(px(760.))
            .mx_auto()
            .px_6()
            .py_5()
            .gap_5();

        // Page header (category header or search results header)
        if searching {
            column = column.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .pb_2()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(format!("Search results for \"{query}\"")),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child("Showing matching settings across all categories."),
                            ),
                    )
                    .child(
                        Button::new("settings-search-clear-header")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .label("Clear")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settings_query
                                    .update(cx, |s, cx| s.set_value("", window, cx));
                                cx.notify();
                            })),
                    ),
            );
        } else {
            let header_actions: Option<AnyElement> = match active_cat {
                SettingsCategory::ProvidersAuth => Some(
                    Button::new("settings-auth-refresh")
                        .ghost()
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .label(if self.auth_loading {
                            "Checking…"
                        } else {
                            "Refresh"
                        })
                        .disabled(self.auth_loading)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_provider_auth(cx);
                        }))
                        .into_any_element(),
                ),
                SettingsCategory::Toolchains => Some(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Button::new("toolchains-rescan")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label("Rescan")
                                .on_click(cx.listener(|this, _, _, cx| this.scan_toolchains(cx))),
                        )
                        .when(missing_detected_lsp_count > 0, |row| {
                            row.child(
                                Button::new("toolchains-install-all")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label(format!(
                                        "Install Detected ({missing_detected_lsp_count})"
                                    ))
                                    .disabled(!self.toolchain_installing.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_all_detected_toolchains(cx);
                                    })),
                            )
                        })
                        .into_any_element(),
                ),
                _ => None,
            };

            column = column.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .pb_2()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(active_cat.label()),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(active_cat.subtitle()),
                            ),
                    )
                    .when_some(header_actions, |row, act| row.child(act)),
            );
        }

        if !any_section {
            column = column.child(
                v_flex()
                    .py_10()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(IconName::Search)
                            .text_color(c::text_subtle()),
                    )
                    .child(
                        div()
                            .text_label()
                            .font_medium()
                            .text_color(c::text_muted())
                            .child(format!("No settings match \"{query}\"")),
                    )
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child("Try searching for \"theme\", \"claude\", \"format\", \"wgsl\", or \"remote\"."),
                    ),
            );
        }

        let oauth_running = self
            .active_oauth
            .as_ref()
            .is_some_and(|flow| flow.is_running());

        // ── 1. APPEARANCE ───────────────────────────────────────────────────
        if show_theme {
            let ext_themes: Vec<_> = self
                .installed_extensions
                .iter()
                .filter(|ext| ext.enabled)
                .flat_map(|ext| ext.themes.iter())
                .collect();

            let builtin_grid =
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .children(c::AppTheme::ALL.iter().enumerate().map(|(ix, &theme)| {
                        let active = self.custom_theme_id.is_none() && self.theme == theme;
                        let swatches = c::preview_swatches(theme);
                        v_flex()
                            .id(("settings-theme", ix))
                            .w(px(164.))
                            .p_2p5()
                            .gap_2()
                            .radius_control()
                            .border_1()
                            .border_color(if active { c::accent() } else { c::border() })
                            .bg(if active {
                                c::element_selected()
                            } else {
                                c::bg()
                            })
                            .cursor_pointer()
                            .hover(|s| {
                                s.bg(if active {
                                    c::element_selected()
                                } else {
                                    c::element_hover()
                                })
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_theme(theme, cx);
                            }))
                            // Mini color palette bar
                            .child(
                                h_flex()
                                    .h(px(14.))
                                    .w_full()
                                    .rounded_sm()
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .children(
                                        swatches
                                            .into_iter()
                                            .map(|hex| div().flex_1().h_full().bg(rgb(hex))),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .truncate()
                                            .text_meta()
                                            .font_medium()
                                            .text_color(if active {
                                                c::text()
                                            } else {
                                                c::text_muted()
                                            })
                                            .child(theme.label()),
                                    )
                                    .when(active, |r| {
                                        r.child(
                                            Icon::new(IconName::Check)
                                                .xsmall()
                                                .text_color(c::accent()),
                                        )
                                    }),
                            )
                    }));

            let mut theme_rows = vec![div().p_3p5().child(builtin_grid).into_any_element()];

            if !ext_themes.is_empty() {
                let ext_grid = v_flex()
                    .p_3p5()
                    .gap_2()
                    .child(
                        div()
                            .text_caption()
                            .font_semibold()
                            .text_color(c::text_subtle())
                            .child("INSTALLED EXTENSION THEMES"),
                    )
                    .child(h_flex().flex_wrap().gap_2().children(
                        ext_themes.into_iter().enumerate().map(|(ix, theme)| {
                            let tid = theme.id.clone();
                            let active = self.custom_theme_id.as_deref() == Some(tid.as_str());
                            let swatches = [
                                theme.palette.bg,
                                theme.palette.surface,
                                theme.palette.accent,
                                theme.palette.green,
                            ];
                            v_flex()
                                .id(("settings-ext-theme", ix))
                                .w(px(164.))
                                .p_2p5()
                                .gap_2()
                                .radius_control()
                                .border_1()
                                .border_color(if active { c::accent() } else { c::border() })
                                .bg(if active {
                                    c::element_selected()
                                } else {
                                    c::bg()
                                })
                                .cursor_pointer()
                                .hover(|s| s.bg(c::element_hover()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_custom_theme(tid.clone(), cx);
                                }))
                                .child(
                                    h_flex()
                                        .h(px(14.))
                                        .w_full()
                                        .rounded_sm()
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(c::border_strong())
                                        .children(
                                            swatches
                                                .into_iter()
                                                .map(|hex| div().flex_1().h_full().bg(rgb(hex))),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_1()
                                                .truncate()
                                                .text_meta()
                                                .font_medium()
                                                .text_color(if active {
                                                    c::text()
                                                } else {
                                                    c::text_muted()
                                                })
                                                .child(theme.name.clone()),
                                        )
                                        .when(active, |r| {
                                            r.child(
                                                Icon::new(IconName::Check)
                                                    .xsmall()
                                                    .text_color(c::accent()),
                                            )
                                        }),
                                )
                        }),
                    ))
                    .into_any_element();
                theme_rows.push(ext_grid);
            }

            column = column.child(setting_card(
                "Color Theme",
                Some("Instant live preview across the editor, chrome, and terminal."),
                Some(
                    Button::new("settings-browse-themes")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Globe)
                        .label("Browse Themes…")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_view(ViewKind::Extensions, cx);
                        }))
                        .into_any_element(),
                ),
                theme_rows,
            ));
        }

        if show_icons {
            let icon_packs = h_flex()
                .flex_wrap()
                .gap_2()
                .p_3p5()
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
                )
                .into_any_element();

            column = column.child(setting_card(
                "File Icon Theme",
                Some("Choose how files and folders are styled in the Explorer tree."),
                None,
                vec![icon_packs],
            ));
        }

        // ── 2. EDITOR & LAYOUT ──────────────────────────────────────────────
        if show_editor {
            let font_px = self.editor_font_size.round() as i32;
            let tab_segmented = h_flex()
                .p_0p5()
                .gap_0p5()
                .radius_control()
                .border_1()
                .border_color(c::border_strong())
                .bg(c::bg())
                .children([2u32, 4u32, 8u32].into_iter().map(|size| {
                    let active = self.tab_size == size;
                    let btn = Button::new(("settings-tab-size", size as usize))
                        .xsmall()
                        .label(format!("{size} spaces"));
                    let btn = if active { btn.primary() } else { btn.ghost() };
                    btn.on_click(cx.listener(move |this, _, _, cx| {
                        this.tab_size = size;
                        this.editor.update(cx, |e, _| e.set_tab_size(size));
                        this.editor_split.update(cx, |e, _| e.set_tab_size(size));
                        this.save_shell_preferences();
                        cx.notify();
                    }))
                }))
                .into_any_element();

            let font_control = h_flex()
                .gap_1p5()
                .items_center()
                .child(value_stepper(
                    format!("{font_px}px"),
                    Button::new("settings-font-dec")
                        .ghost()
                        .xsmall()
                        .label("−")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.adjust_editor_font(-1., false, cx);
                        })),
                    Button::new("settings-font-inc")
                        .ghost()
                        .xsmall()
                        .label("+")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.adjust_editor_font(1., false, cx);
                        })),
                ))
                .when(font_px != 13, |r| {
                    r.child(
                        Button::new("settings-font-reset")
                            .ghost()
                            .xsmall()
                            .label("Reset")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_editor_font(0., true, cx);
                            })),
                    )
                })
                .into_any_element();

            column = column.child(setting_card(
                "Editing & Typography",
                Some("Applies to both primary and split code editors."),
                None,
                vec![
                    setting_row(
                        "Format on Save",
                        "Run the active language server formatter whenever a file is saved.",
                        toggle_pill(
                            "settings-format-on-save",
                            self.format_on_save,
                            "On",
                            "Off",
                            cx.listener(|this, _, _, cx| {
                                this.format_on_save = !this.format_on_save;
                                this.save_shell_preferences();
                                cx.notify();
                            }),
                        ),
                    ),
                    setting_row(
                        "Auto-Save",
                        "Automatically write modified editor buffers to disk after edits.",
                        toggle_pill(
                            "settings-auto-save",
                            self.auto_save,
                            "On",
                            "Off",
                            cx.listener(|this, _, _, cx| {
                                this.auto_save = !this.auto_save;
                                let auto_save = this.auto_save;
                                this.editor.update(cx, |e, _| e.set_auto_save(auto_save));
                                this.editor_split
                                    .update(cx, |e, _| e.set_auto_save(auto_save));
                                this.save_shell_preferences();
                                cx.notify();
                            }),
                        ),
                    ),
                    setting_row(
                        "Soft Wrap",
                        "Wrap long source lines to stay within the viewport width.",
                        toggle_pill(
                            "settings-soft-wrap",
                            self.soft_wrap,
                            "On",
                            "Off",
                            cx.listener(|this, _, window, cx| {
                                this.toggle_soft_wrap(window, cx);
                            }),
                        ),
                    ),
                    setting_row(
                        "Tab Size",
                        "Spaces inserted per indentation level.",
                        tab_segmented,
                    ),
                    setting_row(
                        "Editor Font Size",
                        "Monospace code size in pixels (default 13px).",
                        font_control,
                    ),
                ],
            ));
        }

        if show_layout {
            let sidebar_w = self.sidebar_width.round() as i32;
            let agent_w = self.agent_width.round() as i32;
            let term_h = self.terminal_height.round() as i32;

            let compact_dim = |label: &'static str, stepper: AnyElement| {
                h_flex()
                    .flex_1()
                    .min_w(px(200.))
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .px_2p5()
                    .py_1p5()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_meta()
                            .font_medium()
                            .text_color(c::text_muted())
                            .child(label),
                    )
                    .child(stepper)
            };

            let compact_row = h_flex()
                .flex_wrap()
                .px_3p5()
                .py_2p5()
                .gap_2()
                .child(compact_dim(
                    "Sidebar Width",
                    value_stepper(
                        format!("{sidebar_w}px"),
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
                    ),
                ))
                .child(compact_dim(
                    "Agent Dock",
                    value_stepper(
                        format!("{agent_w}px"),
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
                    ),
                ))
                .child(compact_dim(
                    "Terminal Height",
                    value_stepper(
                        format!("{term_h}px"),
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
                    ),
                ))
                .into_any_element();

            column = column.child(setting_card(
                "Workspace Layout",
                Some("Default dock dimensions (you can also drag panel dividers directly in the IDE)."),
                Some(
                    Button::new("layout-reset-sizes")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Undo)
                        .label("Reset Panel Sizes")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar_width = 250.;
                            this.agent_width = 430.;
                            this.terminal_height = 280.;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                vec![compact_row],
            ));
        }

        // ── 3. KEYBOARD SHORTCUTS ───────────────────────────────────────────
        if show_shortcuts {
            for (group_name, items) in filtered_shortcut_groups {
                let rows: Vec<AnyElement> = items
                    .into_iter()
                    .map(|(desc, keys)| {
                        h_flex()
                            .px_3p5()
                            .py_2()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .child(div().text_label().text_color(c::text()).child(desc))
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .radius_control()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .font_family(MONO)
                                    .text_meta()
                                    .text_color(c::accent())
                                    .child(keys),
                            )
                            .into_any_element()
                    })
                    .collect();
                column = column.child(setting_card(group_name, None, None, rows));
            }
        }

        // ── 4. PROVIDERS & AUTH ─────────────────────────────────────────────
        if show_providers {
            if let Some((msg, is_err)) = self.auth_notice.clone() {
                column = column.child(
                    h_flex()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .radius_control()
                        .bg(c::surface())
                        .border_1()
                        .border_color(if is_err { c::red() } else { c::green() })
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_meta()
                                .text_color(if is_err { c::red() } else { c::green() })
                                .child(msg),
                        )
                        .child(
                            Button::new("settings-auth-notice-dismiss")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.auth_notice = None;
                                    cx.notify();
                                })),
                        ),
                );
            }

            let provider_rows: Vec<AnyElement> = Provider::ALL
                .into_iter()
                .enumerate()
                .map(|(ix, provider)| {
                    let selected = provider == self.provider;
                    let cli_installed_opt = installed(provider);
                    let cli_installed = cli_installed_opt == Some(true);
                    let (auth_label, auth_color) =
                        self.provider_auth_badge(provider, cli_installed_opt);
                    let active_flow = self
                        .active_oauth
                        .as_ref()
                        .filter(|f| f.target == OAuthTarget::Provider(provider))
                        .cloned();
                    let query_matches_provider = searching
                        && (provider.label().to_ascii_lowercase().contains(&query)
                            || provider.command().to_ascii_lowercase().contains(&query));
                    let expanded = self.settings_expanded_provider == Some(provider)
                        || active_flow.is_some()
                        || query_matches_provider;

                    let claude_logged_in = self
                        .auth_overview
                        .claude
                        .as_ref()
                        .is_some_and(|s| s.logged_in);
                    let codex_logged_in = self.auth_overview.codex.logged_in;
                    let muse_signed_in = self.auth_overview.muse.signed_in;
                    let opencode_signed_in = self.auth_overview.opencode.signed_in;
                    let mimo_signed_in = self.auth_overview.mimo.signed_in;

                    // Compact 1-line summary header (click to expand/collapse)
                    let header_row = h_flex()
                        .id(("settings-provider-row", ix))
                        .px_3p5()
                        .py_2p5()
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .bg(if expanded {
                            c::element()
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(|s| s.bg(c::element_hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.settings_expanded_provider == Some(provider) {
                                this.settings_expanded_provider = None;
                            } else {
                                this.settings_expanded_provider = Some(provider);
                            }
                            cx.notify();
                        }))
                        .child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .text_color(c::text_subtle()),
                        )
                        .child(
                            div()
                                .text_label()
                                .font_medium()
                                .text_color(c::text())
                                .child(provider.label()),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(c::bg())
                                .font_family(MONO)
                                .text_caption()
                                .text_color(c::text_subtle())
                                .child(provider.command()),
                        )
                        .when(selected, |r| {
                            r.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(c::element_selected())
                                    .border_1()
                                    .border_color(c::accent())
                                    .text_caption()
                                    .font_medium()
                                    .text_color(c::accent())
                                    .child("Default"),
                            )
                        })
                        .child(div().flex_1())
                        .child(
                            h_flex()
                                .px_2()
                                .py_0p5()
                                .gap_1()
                                .rounded_full()
                                .bg(c::bg())
                                .border_1()
                                .border_color(c::border())
                                .items_center()
                                .child(div().size(px(6.)).rounded_full().bg(auth_color))
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(auth_color)
                                        .child(auth_label),
                                ),
                        );

                    let mut container = v_flex().child(header_row);

                    if expanded {
                        let mut drawer = v_flex()
                            .px_3p5()
                            .pb_3()
                            .pt_2()
                            .gap_2()
                            .bg(c::bg())
                            .border_t_1()
                            .border_color(c::border());

                        // Action bar: Set Default + Auth kind + Docs
                        drawer = drawer.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(format!("Auth: {}", provider.auth_kind_label())),
                                )
                                .child(div().flex_1())
                                .when(!selected, |r| {
                                    r.child(
                                        Button::new(("settings-provider-default", ix))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Check)
                                            .label("Set as Default")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.set_default_provider(provider, cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new(("settings-provider-docs", ix))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ExternalLink)
                                        .label("Setup Docs")
                                        .tooltip(provider.setup_url())
                                        .on_click(move |_, _, _| {
                                            crate::workspace::open_external_url(
                                                provider.setup_url(),
                                            );
                                        }),
                                ),
                        );

                        if cli_installed_opt == Some(false) {
                            drawer = drawer.child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(provider.missing()),
                            );
                        }

                        match provider {
                            Provider::Claude if cli_installed => {
                                let mut row = h_flex().flex_wrap().gap_1p5().items_center();
                                let claude_ai_btn = Button::new("auth-claude-ai")
                                    .xsmall()
                                    .label("Sign in with Claude.ai (OAuth)")
                                    .disabled(oauth_running || self.auth_busy);
                                let claude_ai_btn = if !claude_logged_in {
                                    claude_ai_btn.primary()
                                } else {
                                    claude_ai_btn.ghost()
                                };
                                row = row
                                    .child(claude_ai_btn.on_click(cx.listener(|this, _, _, cx| {
                                        this.start_claude_login("claudeai", cx);
                                    })))
                                    .child(
                                        Button::new("auth-claude-console")
                                            .ghost()
                                            .xsmall()
                                            .label("API Console (OAuth)")
                                            .disabled(oauth_running || self.auth_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.start_claude_login("console", cx);
                                            })),
                                    );
                                if claude_logged_in {
                                    row = row.child(
                                        Button::new("auth-claude-logout")
                                            .ghost()
                                            .xsmall()
                                            .label("Sign Out")
                                            .disabled(self.auth_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.logout_claude(cx);
                                            })),
                                    );
                                }
                                drawer = drawer.child(row);
                                if let Some(flow) = active_flow {
                                    drawer = drawer.child(self.render_oauth_status_box(
                                        "claude", flow, false, cx,
                                    ));
                                }
                            }
                            Provider::Antigravity if cli_installed => {
                                let agy_btn = Button::new("auth-agy-login")
                                    .xsmall()
                                    .label(if self.auth_overview.antigravity_signed_in {
                                        "Re-authenticate Google (OAuth)"
                                    } else {
                                        "Sign in with Google (OAuth)"
                                    })
                                    .disabled(oauth_running);
                                let agy_btn = if !self.auth_overview.antigravity_signed_in {
                                    agy_btn.primary()
                                } else {
                                    agy_btn.ghost()
                                };
                                drawer = drawer.child(h_flex().gap_1p5().items_center().child(
                                    agy_btn.on_click(cx.listener(|this, _, _, cx| {
                                        this.start_antigravity_login(cx);
                                    })),
                                ));
                                if let Some(flow) = active_flow {
                                    drawer = drawer.child(self.render_oauth_status_box(
                                        "agy", flow, true, cx,
                                    ));
                                }
                            }
                            Provider::Codex if cli_installed => {
                                let mut row = h_flex().flex_wrap().gap_1p5().items_center();
                                let codex_btn = Button::new("auth-codex-browser")
                                    .xsmall()
                                    .label("Sign in with ChatGPT (OAuth)")
                                    .disabled(oauth_running || self.auth_busy);
                                let codex_btn = if !codex_logged_in {
                                    codex_btn.primary()
                                } else {
                                    codex_btn.ghost()
                                };
                                row = row
                                    .child(codex_btn.on_click(cx.listener(|this, _, _, cx| {
                                        this.start_codex_login("browser", cx);
                                    })))
                                    .child(
                                        Button::new("auth-codex-device")
                                            .ghost()
                                            .xsmall()
                                            .label("Device Code OAuth")
                                            .disabled(oauth_running || self.auth_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.start_codex_login("device", cx);
                                            })),
                                    );
                                if codex_logged_in {
                                    row = row.child(
                                        Button::new("auth-codex-logout")
                                            .ghost()
                                            .xsmall()
                                            .label("Sign Out")
                                            .disabled(self.auth_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.logout_codex(cx);
                                            })),
                                    );
                                }
                                drawer = drawer.child(row);
                                if let Some(flow) = active_flow {
                                    drawer = drawer.child(self.render_oauth_status_box(
                                        "codex", flow, false, cx,
                                    ));
                                }
                            }
                            Provider::Muse if cli_installed => {
                                let mut row = h_flex().flex_wrap().gap_1p5().items_center();
                                let muse_btn = Button::new("auth-muse-oauth")
                                    .xsmall()
                                    .label("Sign in with Meta (OAuth)")
                                    .disabled(oauth_running || self.auth_busy);
                                let muse_btn = if !muse_signed_in {
                                    muse_btn.primary()
                                } else {
                                    muse_btn.ghost()
                                };
                                row = row
                                    .child(muse_btn.on_click(cx.listener(|this, _, _, cx| {
                                        this.start_muse_login(cx);
                                    })))
                                    .child(
                                        Button::new("auth-muse-term")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::SquareTerminal)
                                            .label("Terminal Login")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.launch_provider_cli_login(
                                                    Provider::Muse,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    );
                                if muse_signed_in {
                                    row = row.child(
                                        Button::new("auth-muse-logout")
                                            .ghost()
                                            .xsmall()
                                            .label("Sign Out")
                                            .disabled(self.auth_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.logout_muse(cx);
                                            })),
                                    );
                                }
                                drawer = drawer.child(row);
                                if let Some(flow) = active_flow {
                                    drawer = drawer.child(self.render_oauth_status_box(
                                        "muse", flow, false, cx,
                                    ));
                                }
                            }
                            Provider::MiMo if cli_installed => {
                                let mut row = h_flex().flex_wrap().gap_1p5().items_center();
                                let mimo_btn = Button::new("auth-mimo-oauth")
                                    .xsmall()
                                    .label("Sign in with MiMo (OAuth)")
                                    .disabled(oauth_running || self.auth_busy);
                                let mimo_btn = if !mimo_signed_in {
                                    mimo_btn.primary()
                                } else {
                                    mimo_btn.ghost()
                                };
                                row = row
                                    .child(mimo_btn.on_click(cx.listener(|this, _, _, cx| {
                                        this.start_mimo_login(cx);
                                    })))
                                    .child(
                                        Button::new("auth-mimo-term")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::SquareTerminal)
                                            .label("Terminal Login")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.launch_provider_cli_login(
                                                    Provider::MiMo,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    );
                                if mimo_signed_in {
                                    row = row.child(
                                        Button::new("auth-mimo-logout")
                                            .ghost()
                                            .xsmall()
                                            .label("Sign Out")
                                            .disabled(self.auth_busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.logout_mimo(cx);
                                            })),
                                    );
                                }
                                drawer = drawer.child(row);
                                if let Some(flow) = active_flow {
                                    drawer = drawer.child(self.render_oauth_status_box(
                                        "mimo", flow, false, cx,
                                    ));
                                }
                            }
                            Provider::OpenCode if cli_installed => {
                                let mut row = h_flex().flex_wrap().gap_1p5().items_center();
                                let oc_btn = Button::new("auth-opencode-login")
                                    .xsmall()
                                    .icon(IconName::SquareTerminal)
                                    .label("Connect Provider OAuth / API");
                                let oc_btn = if !opencode_signed_in {
                                    oc_btn.primary()
                                } else {
                                    oc_btn.ghost()
                                };
                                row =
                                    row.child(oc_btn.on_click(cx.listener(|this, _, window, cx| {
                                        this.launch_provider_cli_login(
                                            Provider::OpenCode,
                                            window,
                                            cx,
                                        );
                                    })));
                                if opencode_signed_in {
                                    row = row.child(
                                        Button::new("auth-opencode-logout")
                                            .ghost()
                                            .xsmall()
                                            .label("Sign Out (Terminal)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.launch_provider_cli_logout(
                                                    Provider::OpenCode,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    );
                                }
                                drawer = drawer.child(row).child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child("Interactive multi-provider OAuth & API menu (Anthropic, OpenAI, GitHub Copilot, OpenRouter, or shared SubQ key)."),
                                );
                            }
                            Provider::SubQ => {
                                let has_saved = self.auth_overview.subq.source == "settings";
                                drawer = drawer
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .px_2()
                                                    .py_0p5()
                                                    .radius_control()
                                                    .border_1()
                                                    .border_color(c::border_strong())
                                                    .bg(c::surface())
                                                    .child(
                                                        Textarea::new(&self.subq_key_input)
                                                            .appearance(false)
                                                            .bordered(false),
                                                    ),
                                            )
                                            .child(
                                                Button::new("auth-subq-save")
                                                    .primary()
                                                    .xsmall()
                                                    .label("Verify & Save")
                                                    .disabled(self.auth_busy)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.save_subq_api_key(window, cx);
                                                    })),
                                            )
                                            .when(has_saved, |r| {
                                                r.child(
                                                    Button::new("auth-subq-clear")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("Clear Key")
                                                        .disabled(self.auth_busy)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.clear_subq_api_key(cx);
                                                        })),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_subtle())
                                            .child("SubQ uses API keys (no OAuth). Stored encrypted in subq.json and automatically shared with OpenCode."),
                                    );
                            }
                            Provider::Bonsai | Provider::SillyTavern if cli_installed => {
                                drawer = drawer.child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child("Runs locally on your machine — no cloud OAuth sign-in required."),
                                );
                            }
                            Provider::Hermes if cli_installed => {
                                drawer = drawer
                                    .child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .items_center()
                                            .child(
                                                Button::new("auth-hermes-login")
                                                    .primary()
                                                    .xsmall()
                                                    .icon(IconName::SquareTerminal)
                                                    .label("Terminal Login (`hermes login`)")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.launch_provider_cli_login(
                                                            Provider::Hermes,
                                                            window,
                                                            cx,
                                                        );
                                                    })),
                                            )
                                            .child(
                                                Button::new("auth-hermes-logout")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("Sign Out (Terminal)")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.launch_provider_cli_logout(
                                                            Provider::Hermes,
                                                            window,
                                                            cx,
                                                        );
                                                    })),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_subtle())
                                            .child("Uses Hermes CLI config (~/.hermes/config.yaml) or portal sign-in. Run `hermes login` in the terminal to configure or refresh credentials."),
                                    );
                            }
                            _ => {}
                        }

                        container = container.child(drawer);
                    }

                    container.into_any_element()
                })
                .collect();

            column = column.child(setting_card(
                "AI Providers",
                Some("Click any provider to sign in, enter an API key, or change the default."),
                Some(
                    div()
                        .text_meta()
                        .text_color(c::text_subtle())
                        .child(format!(
                            "{installed_count}/{} installed · Default: {}",
                            Provider::ALL.len(),
                            self.provider.label()
                        ))
                        .into_any_element(),
                ),
                provider_rows,
            ));
        }

        if show_integrations {
            let gh = &self.auth_overview.github;
            let gh_oauth_flow = self
                .active_oauth
                .as_ref()
                .filter(|f| f.target == OAuthTarget::GitHub)
                .cloned();
            let gh_expanded = self.settings_github_expanded
                || gh_oauth_flow.is_some()
                || (searching && query.contains("github"));
            let (gh_label, gh_color) = match gh.active_source.as_str() {
                "cli" => {
                    let acct = gh
                        .cli_account
                        .as_deref()
                        .map(|a| format!(" · @{a}"))
                        .unwrap_or_default();
                    (format!("Connected{acct}"), c::green())
                }
                "pat" => {
                    let acct = gh
                        .cli_account
                        .as_deref()
                        .map(|a| format!(" · @{a}"))
                        .unwrap_or_default();
                    (format!("PAT Saved{acct}"), c::green())
                }
                "env" => ("GITHUB_TOKEN env".into(), c::green()),
                _ => ("Not connected".into(), c::yellow()),
            };

            let mut gh_row = v_flex().child(
                h_flex()
                    .id("settings-github-row")
                    .px_3p5()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .bg(if gh_expanded {
                        c::element()
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(c::element_hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_github_expanded = !this.settings_github_expanded;
                        cx.notify();
                    }))
                    .child(
                        Icon::new(if gh_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall()
                        .text_color(c::text_subtle()),
                    )
                    .child(
                        Icon::new(IconName::Github)
                            .xsmall()
                            .text_color(c::text_muted()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_label()
                                    .font_medium()
                                    .text_color(c::text())
                                    .child("GitHub Account"),
                            )
                            .child(div().text_meta().text_color(c::text_subtle()).child(
                                "PRs, Issues, and release checks via `gh` OAuth or encrypted PAT.",
                            )),
                    )
                    .child(
                        h_flex()
                            .px_2()
                            .py_0p5()
                            .gap_1()
                            .rounded_full()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::border())
                            .items_center()
                            .child(div().size(px(6.)).rounded_full().bg(gh_color))
                            .child(div().text_caption().text_color(gh_color).child(gh_label)),
                    )
                    .child(
                        Button::new("auth-gh-open-hub")
                            .ghost()
                            .xsmall()
                            .label("Open Hub")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_view(ViewKind::GitHub, cx);
                            })),
                    ),
            );

            if gh_expanded {
                let mut drawer = v_flex()
                    .px_3p5()
                    .pb_3()
                    .pt_2()
                    .gap_2()
                    .bg(c::bg())
                    .border_t_1()
                    .border_color(c::border());

                if gh.gh_cli_installed {
                    let oauth_btn = Button::new("auth-gh-oauth")
                        .xsmall()
                        .label(if gh.has_cli {
                            "Re-authenticate GitHub (OAuth)"
                        } else {
                            "Sign in with GitHub (OAuth)"
                        })
                        .disabled(oauth_running || self.auth_busy);
                    let oauth_btn = if !gh.has_cli && !gh.has_pat {
                        oauth_btn.primary()
                    } else {
                        oauth_btn.ghost()
                    };
                    drawer = drawer.child(
                        h_flex()
                            .flex_wrap()
                            .gap_1p5()
                            .items_center()
                            .child(oauth_btn.on_click(cx.listener(|this, _, _, cx| {
                                this.start_github_oauth(cx);
                            })))
                            .when(gh.has_cli, |r| {
                                r.child(
                                    Button::new("auth-gh-cli-logout")
                                        .ghost()
                                        .xsmall()
                                        .label("Sign Out (`gh`)")
                                        .disabled(self.auth_busy)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.logout_github_cli(cx);
                                        })),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                Button::new("auth-gh-tokens-page")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .label("Create PAT")
                                    .on_click(|_, _, _| {
                                        crate::workspace::open_external_url(
                                            "https://github.com/settings/tokens",
                                        );
                                    }),
                            ),
                    );
                } else {
                    drawer = drawer.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(
                                    "Paste a GitHub Personal Access Token below to authenticate.",
                                ),
                            )
                            .child(
                                Button::new("auth-gh-tokens-page")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .label("Create PAT")
                                    .on_click(|_, _, _| {
                                        crate::workspace::open_external_url(
                                            "https://github.com/settings/tokens",
                                        );
                                    }),
                            ),
                    );
                }

                if let Some(flow) = gh_oauth_flow {
                    drawer = drawer.child(self.render_oauth_status_box("github", flow, false, cx));
                }

                drawer = drawer.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .px_2()
                                .py_0p5()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::surface())
                                .child(
                                    Textarea::new(&self.github_pat_input)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                        .child(
                            Button::new("auth-gh-save")
                                .primary()
                                .xsmall()
                                .label("Verify & Save PAT")
                                .disabled(self.auth_busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_github_pat(window, cx);
                                })),
                        )
                        .when(gh.has_pat, |r| {
                            r.child(
                                Button::new("auth-gh-clear")
                                    .ghost()
                                    .xsmall()
                                    .label("Clear PAT")
                                    .disabled(self.auth_busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clear_github_pat(cx);
                                    })),
                            )
                        }),
                );

                gh_row = gh_row.child(drawer);
            }

            let has_colab = self.installed_extensions.iter().any(|ext| {
                ext.can_activate_runtime() && crate::extensions::is_google_colab_id(&ext.id)
            });
            let (colab_label, colab_color) = if !self.colab_node_available {
                ("Node.js v18+ Required", c::red())
            } else if !has_colab {
                ("Not enabled yet", c::yellow())
            } else if !self.kernel_listing.servers.is_empty() {
                ("Connected", c::green())
            } else {
                ("Ready · DPAPI OAuth", c::accent())
            };

            let colab_row = h_flex()
                .px_3p5()
                .py_2p5()
                .gap_2()
                .items_center()
                .child(Icon::new(IconName::Cpu).xsmall().text_color(c::accent()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_label()
                                .font_medium()
                                .text_color(c::text())
                                .child("Google Colab Runtime"),
                        )
                        .child(div().text_meta().text_color(c::text_subtle()).child(
                            "Ephemeral GPU/TPU offload with auto-shutdown, single-flight lock, and DPAPI-encrypted OAuth.",
                        )),
                )
                .child(
                    h_flex()
                        .px_2()
                        .py_0p5()
                        .gap_1()
                        .rounded_full()
                        .bg(c::bg())
                        .border_1()
                        .border_color(c::border())
                        .items_center()
                        .child(div().size(px(6.)).rounded_full().bg(colab_color))
                        .child(
                            div()
                                .text_caption()
                                .text_color(colab_color)
                                .child(colab_label),
                        ),
                )
                .child(
                    Button::new("settings-open-colab-hub")
                        .ghost()
                        .xsmall()
                        .label("Open Hub")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_view(ViewKind::Colab, cx);
                        })),
                )
                .into_any_element();

            column = column.child(setting_card(
                "Cloud Integrations",
                Some("External developer platforms linked to your local VelumCode profile."),
                None,
                vec![gh_row.into_any_element(), colab_row],
            ));
        }

        // ── 5. TOOLS & MCP ──────────────────────────────────────────────────
        if show_approvals {
            let approval_segmented = h_flex()
                .p_0p5()
                .gap_0p5()
                .radius_control()
                .border_1()
                .border_color(c::border_strong())
                .bg(c::bg())
                .child({
                    let button = Button::new("settings-ask")
                        .xsmall()
                        .label("Ask before tools");
                    let button = if self.yolo {
                        button.ghost()
                    } else {
                        button.primary()
                    };
                    button.on_click(cx.listener(|this, _, _, cx| {
                        this.set_global_approval_mode(false, cx);
                    }))
                })
                .child({
                    let button = Button::new("settings-auto").xsmall().label("Auto-approve");
                    let button = if self.yolo {
                        button.primary()
                    } else {
                        button.ghost()
                    };
                    button.on_click(cx.listener(|this, _, _, cx| {
                        this.set_global_approval_mode(true, cx);
                    }))
                })
                .into_any_element();

            column = column.child(setting_card(
                "Tool Approval Policy",
                Some("Controls whether AI agents ask confirmation before executing tools."),
                None,
                vec![setting_row(
                    "Global Execution Mode",
                    if self.yolo {
                        "Agents execute tool calls automatically without prompting."
                    } else {
                        "Prompt before file writes, shell commands, or external tool calls."
                    },
                    approval_segmented,
                )],
            ));
        }

        if show_tools_mcp {
            column = column.child(self.tools_mcp_section(cx));
        }

        // ── 5b. GATEWAYS & WEBHOOKS ─────────────────────────────────────────
        if show_gateways {
            column = column.child(self.gateways_section(cx));
        }

        // ── 6. REMOTE ACCESS ────────────────────────────────────────────────
        if show_remote {
            column = column.child(self.remote_access_section(cx));
        }

        // ── 7. LANGUAGES & LSP TOOLCHAINS ───────────────────────────────────
        if show_toolchains {
            if let Some((msg, is_err)) = self.toolchain_notice.clone() {
                column = column.child(
                    h_flex()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .radius_control()
                        .bg(c::surface())
                        .border_1()
                        .border_color(if is_err { c::red() } else { c::green() })
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_meta()
                                .text_color(if is_err { c::red() } else { c::green() })
                                .child(msg),
                        )
                        .child(
                            Button::new("settings-toolchain-notice-dismiss")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toolchain_notice = None;
                                    cx.notify();
                                })),
                        ),
                );
            }

            // Sort detected-in-workspace toolchains first for instant scanning
            let mut ordered: Vec<(usize, &crate::toolchains::ToolchainStatus)> =
                self.toolchains.iter().enumerate().collect();
            ordered.sort_by_key(|(_, tc)| (!tc.detected_in_workspace, tc.is_installed()));

            let rows: Vec<AnyElement> = ordered
                .into_iter()
                .map(|(ix, tc)| {
                    let key = tc.spec.key.to_owned();
                    let installing = self.toolchain_installing.contains(tc.spec.key);
                    let is_installed = tc.is_installed();
                    let (icon, color) = if is_installed {
                        (IconName::CircleCheck, c::green())
                    } else if tc.detected_in_workspace {
                        (IconName::TriangleAlert, c::yellow())
                    } else {
                        (IconName::Info, c::text_subtle())
                    };
                    let label = if installing {
                        "Installing…"
                    } else if is_installed {
                        "Reinstall"
                    } else {
                        "Install"
                    };
                    let btn = Button::new(("toolchain-install", ix))
                        .xsmall()
                        .label(label)
                        .disabled(installing);
                    let btn = if !is_installed && tc.detected_in_workspace {
                        btn.primary()
                    } else {
                        btn.ghost()
                    };

                    h_flex()
                        .id(("toolchain-row", ix))
                        .px_3p5()
                        .py_2p5()
                        .gap_2p5()
                        .items_center()
                        .child(Icon::new(icon).xsmall().text_color(color))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_label()
                                                .font_medium()
                                                .text_color(c::text())
                                                .child(tc.spec.name),
                                        )
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(c::bg())
                                                .font_family(MONO)
                                                .text_caption()
                                                .text_color(c::text_subtle())
                                                .child(tc.spec.server_name),
                                        )
                                        .when(tc.detected_in_workspace, |r| {
                                            r.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_full()
                                                    .bg(c::element_selected())
                                                    .text_caption()
                                                    .font_medium()
                                                    .text_color(c::accent())
                                                    .child("Detected"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .truncate()
                                        .child(tc.detail.clone()),
                                ),
                        )
                        .child(btn.on_click(cx.listener(move |this, _, _, cx| {
                            this.install_toolchain(key.clone(), cx);
                        })))
                        .into_any_element()
                })
                .collect();

            column = column.child(setting_card(
                "Managed Language Servers",
                Some("Detected workspace languages are pinned at the top and installed into Velum's managed tools folder."),
                None,
                rows,
            ));
        }

        // ── 8. WORKSPACE & UPDATES ──────────────────────────────────────────
        if show_workspace {
            let branch_text = if self.branch.is_empty() {
                "Not a git repository (or detached HEAD)".into()
            } else {
                format!("Git branch: {}", self.branch)
            };

            column = column.child(setting_card(
                "Current Workspace",
                None,
                Some(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Button::new("settings-open-folder")
                                .ghost()
                                .xsmall()
                                .icon(IconName::FolderOpen)
                                .label("Open Folder")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.open_workspace_folder(cx)),
                                ),
                        )
                        .child(
                            Button::new("settings-open-terminal")
                                .ghost()
                                .xsmall()
                                .icon(IconName::SquareTerminal)
                                .label("Terminal")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_terminal(window, cx)
                                })),
                        )
                        .into_any_element(),
                ),
                vec![v_flex()
                    .px_3p5()
                    .py_2p5()
                    .gap_1()
                    .child(
                        div()
                            .font_family(MONO)
                            .text_meta()
                            .text_color(c::text())
                            .truncate()
                            .child(self.workspace_path()),
                    )
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(branch_text),
                    )
                    .into_any_element()],
            ));
        }

        if show_updates {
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
                    (
                        format!("Update v{} available{size}", info.version),
                        c::green(),
                    )
                }
                crate::updater::UpdateState::Downloading {
                    version,
                    received,
                    total,
                } => (
                    format!(
                        "VelumCode v{version} · {}",
                        crate::updater::download_label(*received, *total)
                    ),
                    c::accent(),
                ),
                crate::updater::UpdateState::Ready { info, .. } => (
                    format!("VelumCode v{} verified. Restart to install.", info.version),
                    c::green(),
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
            let release_url = match &self.update_state {
                crate::updater::UpdateState::Available(info)
                | crate::updater::UpdateState::Ready { info, .. } => info.release_url.clone(),
                _ => crate::updater::RELEASES_PAGE_URL.to_owned(),
            };
            let busy = !self.update_state.can_check();

            let status_row = v_flex()
                .px_3p5()
                .py_2p5()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .flex_1()
                                .text_meta()
                                .text_color(status_color)
                                .child(status_line),
                        )
                        .child(
                            Button::new("settings-check-updates")
                                .xsmall()
                                .disabled(busy)
                                .label(
                                    if matches!(
                                        self.update_state,
                                        crate::updater::UpdateState::Checking
                                    ) {
                                        "Checking…"
                                    } else {
                                        "Check Now"
                                    },
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.check_for_updates(true, cx);
                                })),
                        )
                        .when_some(self.update_state.action_label(), |d, label| {
                            d.child(
                                Button::new("settings-install-update")
                                    .xsmall()
                                    .primary()
                                    .label(label)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_update(cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("settings-open-releases")
                                .ghost()
                                .xsmall()
                                .icon(IconName::ExternalLink)
                                .label("Releases")
                                .on_click(move |_, _, _| {
                                    crate::updater::open_releases_page(&release_url);
                                }),
                        ),
                )
                .when_some(release_notes, |d, notes| {
                    d.child(
                        div()
                            .radius_control()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::bg())
                            .px_2p5()
                            .py_2()
                            .text_meta()
                            .text_color(c::text_muted())
                            .child(notes),
                    )
                })
                .into_any_element();

            column = column.child(setting_card(
                "Updates & Version",
                None,
                Some(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_full()
                        .bg(c::bg())
                        .border_1()
                        .border_color(c::border())
                        .font_family(MONO)
                        .text_caption()
                        .text_color(c::text_muted())
                        .child(format!(
                            "v{} · {}",
                            crate::updater::CURRENT_VERSION,
                            crate::updater::REPO_SLUG
                        ))
                        .into_any_element(),
                ),
                vec![
                    status_row,
                    setting_row(
                        "Check for Updates on Startup",
                        "Automatically check GitHub Releases for Ed25519-signed updates when VelumCode launches.",
                        toggle_pill(
                            "settings-auto-updates",
                            self.auto_check_updates,
                            "On",
                            "Off",
                            cx.listener(|this, _, _, cx| {
                                this.auto_check_updates = !this.auto_check_updates;
                                this.save_shell_preferences();
                                cx.notify();
                            }),
                        ),
                    ),
                ],
            ));
        }

        if show_backend {
            column = column.child(setting_card(
                "Runtime & Storage",
                None,
                None,
                vec![h_flex()
                    .px_3p5()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .child(div().size(px(7.)).rounded_full().bg(if backend_ok {
                        c::green()
                    } else {
                        c::yellow()
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_0p5()
                            .child(div().text_label().text_color(c::text()).child(backend_line))
                            .child(div().text_meta().text_color(c::text_subtle()).child(
                                "Preferences are saved under settings.gpui in appearance.json.",
                            )),
                    )
                    .into_any_element()],
            ));
        }

        let scroll_pane = div()
            .id("settings-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .child(column);

        let content = h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(sidebar)
            .child(scroll_pane)
            .into_any_element();
        self.panel_frame("Settings", content, cx)
    }

    fn render_oauth_status_box(
        &self,
        id_prefix: &'static str,
        flow: ActiveOAuthFlow,
        show_code_input: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flow_url = flow.url.clone();
        let device_code = flow.device_code.clone();
        let needs_code = show_code_input && flow.phase == "code";
        let mut box_el = v_flex()
            .p_2p5()
            .gap_2()
            .radius_control()
            .bg(c::surface())
            .border_1()
            .border_color(c::accent())
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        Icon::new(IconName::LoaderCircle)
                            .xsmall()
                            .text_color(c::accent()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .text_color(c::text())
                            .child(flow.message),
                    )
                    .when_some(flow_url, |row, url| {
                        row.child(
                            Button::new((id_prefix, 1usize))
                                .ghost()
                                .xsmall()
                                .icon(IconName::ExternalLink)
                                .label("Open Browser")
                                .on_click(move |_, _, _| {
                                    crate::workspace::open_external_url(&url);
                                }),
                        )
                    })
                    .child(
                        Button::new((id_prefix, 2usize))
                            .ghost()
                            .xsmall()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_active_oauth(cx);
                            })),
                    ),
            );

        if let Some(code) = device_code {
            let copy_val = code.clone();
            box_el = box_el.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_muted())
                            .child("One-time code:"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::accent())
                            .font_family(MONO)
                            .text_body()
                            .font_semibold()
                            .text_color(c::text())
                            .child(code),
                    )
                    .child(
                        Button::new((id_prefix, 3usize))
                            .primary()
                            .xsmall()
                            .icon(IconName::Copy)
                            .label("Copy Code")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_val.clone()));
                                this.auth_notice = Some((
                                    format!("Copied one-time code `{copy_val}` to clipboard."),
                                    false,
                                ));
                                cx.notify();
                            })),
                    ),
            );
        }

        if needs_code {
            box_el = box_el.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .px_2()
                            .py_0p5()
                            .radius_control()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .child(
                                Textarea::new(&self.auth_code_input)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                    )
                    .child(
                        Button::new((id_prefix, 4usize))
                            .primary()
                            .xsmall()
                            .label("Verify Code")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_antigravity_code(window, cx);
                            })),
                    ),
            );
        }

        box_el.into_any_element()
    }

    fn provider_auth_badge(&self, provider: Provider, installed: Option<bool>) -> (String, Hsla) {
        if installed == Some(false) && provider != Provider::SubQ {
            return ("CLI not installed".into(), c::text_subtle());
        }
        if installed.is_none() && provider != Provider::SubQ {
            return ("Checking…".into(), c::text_muted());
        }
        match provider {
            Provider::Claude => {
                if let Some(status) = &self.auth_overview.claude {
                    if status.logged_in {
                        let who = status
                            .email
                            .as_deref()
                            .or(status.org_name.as_deref())
                            .unwrap_or("Authenticated");
                        let tier = status
                            .subscription_type
                            .as_deref()
                            .or(status.auth_method.as_deref())
                            .map(|t| format!(" ({t})"))
                            .unwrap_or_default();
                        (format!("Signed in · {who}{tier}"), c::green())
                    } else {
                        ("Not signed in".into(), c::yellow())
                    }
                } else if self.auth_loading {
                    ("Checking…".into(), c::text_muted())
                } else {
                    ("Not signed in".into(), c::yellow())
                }
            }
            Provider::Antigravity => {
                if self.auth_overview.antigravity_signed_in {
                    ("Google signed in".into(), c::green())
                } else if self.auth_loading {
                    ("Checking…".into(), c::text_muted())
                } else {
                    ("Sign in required".into(), c::yellow())
                }
            }
            Provider::Codex => {
                if self.auth_overview.codex.logged_in {
                    let detail = self
                        .auth_overview
                        .codex
                        .detail
                        .as_deref()
                        .unwrap_or("Authenticated");
                    (format!("Signed in · {detail}"), c::green())
                } else if self.auth_loading {
                    ("Checking…".into(), c::text_muted())
                } else {
                    ("Not signed in".into(), c::yellow())
                }
            }
            Provider::Muse => {
                if self.auth_overview.muse.signed_in {
                    let detail = self
                        .auth_overview
                        .muse
                        .detail
                        .as_deref()
                        .unwrap_or("Signed in");
                    (detail.to_owned(), c::green())
                } else if self.auth_loading {
                    ("Checking…".into(), c::text_muted())
                } else {
                    ("Not signed in".into(), c::yellow())
                }
            }
            Provider::OpenCode => {
                if self.auth_overview.opencode.signed_in {
                    let detail = self
                        .auth_overview
                        .opencode
                        .detail
                        .as_deref()
                        .unwrap_or("Configured");
                    (format!("Connected · {detail}"), c::green())
                } else if self.auth_loading {
                    ("Checking…".into(), c::text_muted())
                } else {
                    ("Not configured".into(), c::yellow())
                }
            }
            Provider::MiMo => {
                if self.auth_overview.mimo.signed_in {
                    let detail = self
                        .auth_overview
                        .mimo
                        .detail
                        .as_deref()
                        .unwrap_or("Signed in");
                    (format!("Signed in · {detail}"), c::green())
                } else if self.auth_loading {
                    ("Checking…".into(), c::text_muted())
                } else {
                    ("Not signed in".into(), c::yellow())
                }
            }
            Provider::SubQ => {
                if self.auth_overview.subq.configured {
                    let label = if self.auth_overview.subq.source == "settings" {
                        "API Key Saved"
                    } else {
                        "SUBQ_API_KEY env"
                    };
                    (label.into(), c::green())
                } else {
                    ("API key needed".into(), c::yellow())
                }
            }
            Provider::Bonsai | Provider::SillyTavern => {
                ("Local ready · No OAuth".into(), c::green())
            }
            Provider::Hermes => ("Hermes CLI · Config Auth".into(), c::green()),
        }
    }
}

/// Multi-word substring matcher for Settings section filtering.
fn settings_section_matches(query: &str, keywords: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    query.split_whitespace().all(|word| keywords.contains(word))
}

/// Determines whether a Settings section is visible for the active category & search query.
/// A non-empty search query spans all categories so users never miss hidden settings.
fn settings_section_visible(
    active: SettingsCategory,
    section: SettingsCategory,
    query: &str,
    keywords: &str,
) -> bool {
    if !query.is_empty() {
        return settings_section_matches(query, keywords);
    }
    active == section
}

#[cfg(test)]
mod tests {
    use super::{settings_section_visible, SettingsCategory};

    #[test]
    fn settings_browse_shows_only_active_category() {
        assert!(settings_section_visible(
            SettingsCategory::Appearance,
            SettingsCategory::Appearance,
            "",
            "theme color"
        ));
        assert!(!settings_section_visible(
            SettingsCategory::Appearance,
            SettingsCategory::ProvidersAuth,
            "",
            "claude oauth"
        ));
    }

    #[test]
    fn settings_search_spans_all_categories() {
        assert!(settings_section_visible(
            SettingsCategory::Appearance,
            SettingsCategory::Toolchains,
            "wgsl",
            "languages lsp toolchains wgsl webgpu"
        ));
        assert!(!settings_section_visible(
            SettingsCategory::Appearance,
            SettingsCategory::Toolchains,
            "claude",
            "languages lsp toolchains wgsl webgpu"
        ));
        assert!(settings_section_visible(
            SettingsCategory::Appearance,
            SettingsCategory::Gateways,
            "gmail",
            "gateway gateways omnichannel messaging email gmail outlook inbox discord slack telegram webhook webhooks inbound curl bearer"
        ));
        assert!(settings_section_visible(
            SettingsCategory::Appearance,
            SettingsCategory::ToolsMcp,
            "gojo",
            "mcp agent tools bridge browser screenshot native desktop control swarm permissions diagnostics workspace access probe gojo roblox forge blender cad colab vault delete deferred"
        ));
    }
}
