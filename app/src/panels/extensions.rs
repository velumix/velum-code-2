//! Zed, VS Code (Open VSX), and Velum Plugins Marketplace panel (`Ctrl+Shift+X`).
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::extensions;
use crate::ui::UiStyled as _;
use crate::{palette as c, ExtensionsTab, Workspace};

impl Workspace {
    /// Zed & VS Code (Open VSX) Extensions Marketplace + Velum Command Plugins.
    pub(crate) fn extensions_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let installed_ids: std::collections::HashSet<&str> = self
            .installed_extensions
            .iter()
            .map(|e| e.id.as_str())
            .collect();

        let tab_btn = |id: &'static str, label: String, tab: ExtensionsTab| {
            let active = self.extensions_tab == tab;
            let btn = Button::new(id).small().label(label);
            let btn = if active { btn.primary() } else { btn.ghost() };
            btn.on_click(cx.listener(move |this, _, _, cx| {
                this.switch_extensions_tab(tab, cx);
            }))
        };

        let header = h_flex()
            .flex_wrap()
            .gap_1p5()
            .pb_2()
            .border_b_1()
            .border_color(c::border())
            .child(tab_btn(
                "ext-tab-market",
                "Velum Market".into(),
                ExtensionsTab::VelumMarket,
            ))
            .child(tab_btn(
                "ext-tab-zed",
                "Zed Extensions".into(),
                ExtensionsTab::BrowseZed,
            ))
            .child(tab_btn(
                "ext-tab-vsx",
                "VS Code (Open VSX)".into(),
                ExtensionsTab::BrowseOpenVsx,
            ))
            .child(tab_btn(
                "ext-tab-installed",
                format!("Installed ({})", self.installed_extensions.len()),
                ExtensionsTab::Installed,
            ))
            .child(tab_btn(
                "ext-tab-velum",
                format!("Velum Plugins ({})", self.velum_plugins.len()),
                ExtensionsTab::VelumPlugins,
            ))
            .child(tab_btn(
                "ext-tab-skills",
                format!("Skills ({})", self.velum_skills.len()),
                ExtensionsTab::Skills,
            ))
            .child(div().flex_1())
            .child(
                Button::new("ext-open-folder")
                    .ghost()
                    .xsmall()
                    .icon(IconName::FolderOpen)
                    .label("Folder")
                    .on_click(cx.listener(|this, _, _, _| this.open_extensions_folder())),
            )
            .child(
                Button::new("ext-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.extensions_loaded_once = false;
                        this.refresh_extensions_view(cx);
                    })),
            );

        let notice = self.extensions_notice.clone().map(|(msg, is_err)| {
            div()
                .px_2p5()
                .py_1p5()
                .radius_control()
                .bg(c::surface())
                .border_1()
                .border_color(if is_err { c::red() } else { c::accent() })
                .text_meta()
                .text_color(if is_err { c::red() } else { c::text() })
                .child(msg)
        });

        let body: AnyElement = match self.extensions_tab {
            ExtensionsTab::VelumMarket => {
                let query = self.extensions_query.read(cx).value().trim().to_ascii_lowercase();
                let filter_kind = self.market_filter;
                let catalog = self
                    .app_handle()
                    .map(|app| crate::backend::market_catalog(&app))
                    .unwrap_or_default();
                let filtered: Vec<_> = catalog
                    .into_iter()
                    .filter(|item| {
                        let kind_ok = filter_kind.is_none_or(|k| item.kind == k);
                        let q_ok = query.is_empty()
                            || item.name.to_ascii_lowercase().contains(&query)
                            || item.tagline.to_ascii_lowercase().contains(&query)
                            || item.category.to_ascii_lowercase().contains(&query)
                            || item.tags.iter().any(|t| t.to_ascii_lowercase().contains(&query));
                        kind_ok && q_ok
                    })
                    .collect();

                let filter_chip = |id: &'static str,
                                   label: &'static str,
                                   target: Option<crate::backend::MarketKind>| {
                    let active = filter_kind == target;
                    let btn = Button::new(id).xsmall().label(label);
                    let btn = if active { btn.primary() } else { btn.ghost() };
                    btn.on_click(cx.listener(move |this, _, _, cx| {
                        this.market_filter = target;
                        cx.notify();
                    }))
                };

                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2p5()
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child("Velum Market — 1-click Procedural Skills, Scheduled Routine Blueprints, Specialist Bots, and MCP Tool Presets."),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1p5()
                            .items_center()
                            .child(filter_chip("mkt-all", "All", None))
                            .child(filter_chip(
                                "mkt-skills",
                                "Skills",
                                Some(crate::backend::MarketKind::Skill),
                            ))
                            .child(filter_chip(
                                "mkt-routines",
                                "Routines",
                                Some(crate::backend::MarketKind::Routine),
                            ))
                            .child(filter_chip(
                                "mkt-bots",
                                "Bots",
                                Some(crate::backend::MarketKind::Bot),
                            ))
                            .child(filter_chip(
                                "mkt-presets",
                                "MCP Presets",
                                Some(crate::backend::MarketKind::Preset),
                            ))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .w(px(260.))
                                    .radius_control()
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .bg(c::surface())
                                    .px_1p5()
                                    .child(Textarea::new(&self.extensions_query).appearance(false)),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("velum-market-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .gap_2p5()
                            .children(filtered.chunks(2).enumerate().map(|(row_ix, pair)| {
                                h_flex()
                                    .gap_2p5()
                                    .items_stretch()
                                    .children(pair.iter().enumerate().map(|(col_ix, item)| {
                                        let ix = row_ix * 2 + col_ix;
                                        let item_id = item.id.clone();
                                        let action_label =
                                            if item.kind == crate::backend::MarketKind::Preset {
                                                "Apply Preset"
                                            } else if item.installed {
                                                "Reinstall"
                                            } else {
                                                "Install"
                                            };
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .p_3p5()
                                            .gap_2()
                                            .justify_between()
                                            .radius_surface()
                                            .border_1()
                                            .border_color(if item.installed {
                                                c::green().opacity(0.65)
                                            } else {
                                                c::border()
                                            })
                                            .bg(c::surface())
                                            .hover(|s| s.border_color(c::border_strong()))
                                            .child(
                                                v_flex()
                                                    .gap_1p5()
                                                    .child(
                                                        h_flex()
                                                            .gap_1p5()
                                                            .items_center()
                                                            .justify_between()
                                                            .child(
                                                                h_flex()
                                                                    .gap_1p5()
                                                                    .items_center()
                                                                    .child(
                                                                        div()
                                                                            .px_2()
                                                                            .py_0p5()
                                                                            .rounded_full()
                                                                            .bg(c::bg())
                                                                            .border_1()
                                                                            .border_color(c::border())
                                                                            .text_caption()
                                                                            .text_color(c::accent())
                                                                            .child(item.badge.clone()),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .text_caption()
                                                                            .text_color(c::text_subtle())
                                                                            .child(item.category.clone()),
                                                                    ),
                                                            )
                                                            .when(item.installed, |el| {
                                                                el.child(
                                                                    div()
                                                                        .px_2()
                                                                        .py_0p5()
                                                                        .rounded_full()
                                                                        .bg(c::bg())
                                                                        .border_1()
                                                                        .border_color(c::green())
                                                                        .text_caption()
                                                                        .text_color(c::green())
                                                                        .child("Installed"),
                                                                )
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_body()
                                                            .font_semibold()
                                                            .text_color(c::text())
                                                            .child(item.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_meta()
                                                            .text_color(c::text_muted())
                                                            .child(item.tagline.clone()),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .pt_1()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_2()
                                                    .child(h_flex().flex_wrap().gap_1().children(
                                                        item.tags.iter().map(|tag| {
                                                            div()
                                                                .px_1p5()
                                                                .py_0p5()
                                                                .rounded_full()
                                                                .bg(c::bg())
                                                                .text_caption()
                                                                .text_color(c::text_subtle())
                                                                .child(format!("#{tag}"))
                                                        }),
                                                    ))
                                                    .child(
                                                        Button::new(("mkt-install", ix))
                                                            .xsmall()
                                                            .map(|b| {
                                                                if item.installed {
                                                                    b.ghost()
                                                                } else {
                                                                    b.primary()
                                                                }
                                                            })
                                                            .label(action_label)
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.install_market_item(
                                                                        item_id.clone(),
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                    ),
                                            )
                                            .into_any_element()
                                    }))
                                    .when(pair.len() == 1, |row| row.child(div().flex_1()))
                                    .into_any_element()
                            })),
                    )
                    .into_any_element()
            }
            ExtensionsTab::BrowseZed | ExtensionsTab::BrowseOpenVsx => {
                let quick_queries = [
                    "dracula",
                    "gruvbox",
                    "nord",
                    "catppuccin",
                    "rose pine",
                    "kanagawa",
                    "solarized",
                    "material",
                    "python",
                    "rust",
                ];
                let source_hint = match self.extensions_tab {
                    ExtensionsTab::BrowseZed => {
                        "Live Zed Extensions Registry (api.zed.dev) — installs Zed color themes, icon themes (Material Icon Theme, Catppuccin Icons, etc.), and language file associations natively."
                    }
                    _ => {
                        "Live Open VSX Registry (VS Code .vsix marketplace) — installs VS Code color themes, file icon packs, and language file associations natively."
                    }
                };
                let cards: Vec<AnyElement> = if self.extensions_loading {
                    vec![crate::motion::loading_rows("extensions-loading", "Searching registry…", 6)
                        .into_any_element()]
                } else if self.extensions_results.is_empty() {
                    vec![div()
                        .py_6()
                        .text_body()
                        .text_color(c::text_subtle())
                        .child("No matching extensions found. Try another search term.")
                        .into_any_element()]
                } else {
                    self.extensions_results
                        .iter()
                        .enumerate()
                        .map(|(ix, item)| {
                            let is_installed = installed_ids.contains(item.id.as_str());
                            let is_installing = self.extensions_installing.contains(&item.id);
                            let item_clone = item.clone();
                            let installed_themes: Vec<extensions::InstalledTheme> = self
                                .installed_extensions
                                .iter()
                                .find(|e| e.id == item.id && e.enabled)
                                .map(|e| e.themes.clone())
                                .unwrap_or_default();
                            let installed_icon_themes: Vec<extensions::InstalledIconTheme> = self
                                .installed_extensions
                                .iter()
                                .find(|e| e.id == item.id && e.enabled)
                                .map(|e| e.icon_themes.clone())
                                .unwrap_or_default();

                            v_flex()
                                .id(("ext-card", ix))
                                .p_2p5()
                                .gap_1p5()
                                .radius_surface()
                                .bg(c::surface())
                                .border_1()
                                .border_color(if is_installed {
                                    c::accent()
                                } else {
                                    c::border()
                                })
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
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
                                                                .text_body()
                                                                .font_semibold()
                                                                .text_color(c::text())
                                                                .truncate()
                                                                .child(item.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .px_1p5()
                                                                .py_0p5()
                                                                .radius_control()
                                                                .bg(c::element())
                                                                .text_meta()
                                                                .text_color(c::accent())
                                                                .child(item.source.short_badge()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_meta()
                                                                .text_color(c::text_subtle())
                                                                .child(format!("v{}", item.version)),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .text_color(c::text_muted())
                                                        .truncate()
                                                        .child(if item.description.is_empty() {
                                                            "No description provided.".to_owned()
                                                        } else {
                                                            item.description.clone()
                                                        }),
                                                ),
                                        )
                                        .child({
                                            let label = if is_installing {
                                                "Installing…"
                                            } else if is_installed {
                                                "Reinstall"
                                            } else {
                                                "Install"
                                            };
                                            let btn = Button::new(("ext-install", ix))
                                                .small()
                                                .label(label)
                                                .disabled(is_installing);
                                            let btn = if is_installed {
                                                btn.ghost()
                                            } else {
                                                btn.primary()
                                            };
                                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                                this.install_extension(item_clone.clone(), cx);
                                            }))
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1p5()
                                        .items_center()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(format!("by {}", item.author))
                                        .child("·")
                                        .child(format!(
                                            "{} downloads",
                                            extensions::format_downloads(item.downloads)
                                        ))
                                        .children(item.provides.iter().map(|tag| {
                                            div()
                                                .px_1p5()
                                                .radius_control()
                                                .bg(c::bg())
                                                .text_color(c::text_muted())
                                                .child(tag.clone())
                                        })),
                                )
                                .when(!installed_themes.is_empty(), |card| {
                                    card.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .pt_1()
                                            .children(installed_themes.into_iter().enumerate().map(
                                                |(tix, theme)| {
                                                    let tid = theme.id.clone();
                                                    let active = self.custom_theme_id.as_deref()
                                                        == Some(tid.as_str());
                                                    let swatch = rgb(theme.palette.accent);
                                                    let bg_dot = rgb(theme.palette.editor_dark);
                                                    h_flex()
                                                        .id(("ext-apply-theme", ix * 1024 + tix))
                                                        .gap_1()
                                                        .items_center()
                                                        .px_2()
                                                        .py_0p5()
                                                        .radius_control()
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .border_color(if active {
                                                            c::accent()
                                                        } else {
                                                            c::border_strong()
                                                        })
                                                        .bg(if active {
                                                            c::element_selected()
                                                        } else {
                                                            c::bg()
                                                        })
                                                        .hover(|s| s.bg(c::element_hover()))
                                                        .child(
                                                            div()
                                                                .size(px(10.))
                                                                .rounded_full()
                                                                .bg(bg_dot)
                                                                .border_1()
                                                                .border_color(swatch),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_meta()
                                                                .text_color(if active {
                                                                    c::text()
                                                                } else {
                                                                    c::text_muted()
                                                                })
                                                                .child(if active {
                                                                    format!("✓ {}", theme.name)
                                                                } else {
                                                                    format!("Apply {}", theme.name)
                                                                }),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.set_custom_theme(
                                                                    tid.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            )),
                                    )
                                })
                                .when(!installed_icon_themes.is_empty(), |card| {
                                    card.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .pt_1()
                                            .children(
                                                installed_icon_themes.into_iter().enumerate().map(
                                                    |(iix, itheme)| {
                                                        let tid = itheme.id.clone();
                                                        let active = self.icon_theme_id.as_deref()
                                                            == Some(tid.as_str());
                                                        h_flex()
                                                            .id((
                                                                "ext-apply-icon",
                                                                ix * 1024 + iix,
                                                            ))
                                                            .gap_1()
                                                            .items_center()
                                                            .px_2()
                                                            .py_0p5()
                                                            .radius_control()
                                                            .cursor_pointer()
                                                            .border_1()
                                                            .border_color(if active {
                                                                c::accent()
                                                            } else {
                                                                c::border_strong()
                                                            })
                                                            .bg(if active {
                                                                c::element_selected()
                                                            } else {
                                                                c::bg()
                                                            })
                                                            .hover(|s| s.bg(c::element_hover()))
                                                            .child(
                                                                Icon::new(IconName::FolderOpen)
                                                                    .xsmall()
                                                                    .text_color(if active {
                                                                        c::accent()
                                                                    } else {
                                                                        c::text_muted()
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_meta()
                                                                    .text_color(if active {
                                                                        c::text()
                                                                    } else {
                                                                        c::text_muted()
                                                                    })
                                                                    .child(if active {
                                                                        format!(
                                                                            "✓ Icons: {}",
                                                                            itheme.name
                                                                        )
                                                                    } else {
                                                                        format!(
                                                                            "Apply Icons: {}",
                                                                            itheme.name
                                                                        )
                                                                    }),
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.set_icon_theme(
                                                                        Some(tid.clone()),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                    },
                                                ),
                                            ),
                                    )
                                })
                                .into_any_element()
                        })
                        .collect()
                };

                v_flex()
                    .gap_2()
                    .child(div().text_meta().text_color(c::text_subtle()).child(source_hint))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Textarea::new(&self.extensions_query).appearance(true)),
                            )
                            .child(
                                Button::new("ext-search-btn")
                                    .primary()
                                    .small()
                                    .icon(IconName::Search)
                                    .label("Search")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let q = this.extensions_query.read(cx).value().to_string();
                                        this.search_extensions(q, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .children(quick_queries.iter().enumerate().map(|(ix, &term)| {
                                Button::new(("ext-chip", ix))
                                    .ghost()
                                    .xsmall()
                                    .label(term)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.extensions_query
                                            .update(cx, |s, cx| s.set_value(term, window, cx));
                                        this.search_extensions(term.to_owned(), cx);
                                    }))
                            })),
                    )
                    .children(cards)
                    .into_any_element()
            }
            ExtensionsTab::Installed => {
                if self.installed_extensions.is_empty() {
                    v_flex()
                        .py_6()
                        .gap_2()
                        .child(
                            div()
                                .text_body()
                                .text_color(c::text_muted())
                                .child("No Zed or VS Code extensions installed yet."),
                        )
                        .child(
                            div()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child("Switch to Zed Extensions or VS Code (Open VSX) above to install themes and language associations in one click."),
                        )
                        .into_any_element()
                } else {
                    let inst_filter = self
                        .installed_ext_query
                        .read(cx)
                        .value()
                        .trim()
                        .to_ascii_lowercase();
                    let filtered_installed: Vec<&extensions::InstalledExtension> = self
                        .installed_extensions
                        .iter()
                        .filter(|ext| {
                            inst_filter.is_empty()
                                || ext.name.to_ascii_lowercase().contains(&inst_filter)
                                || ext.id.to_ascii_lowercase().contains(&inst_filter)
                                || ext.author.to_ascii_lowercase().contains(&inst_filter)
                                || ext.description.to_ascii_lowercase().contains(&inst_filter)
                                || ext
                                    .provides
                                    .iter()
                                    .any(|p| p.to_ascii_lowercase().contains(&inst_filter))
                        })
                        .collect();
                    v_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .px_2()
                                .radius_control()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .items_center()
                                .child(
                                    Icon::new(IconName::Search)
                                        .xsmall()
                                        .text_color(c::text_subtle()),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Textarea::new(&self.installed_ext_query)
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                                )
                                .when(!inst_filter.is_empty(), |d| {
                                    d.child(
                                        Button::new("ext-inst-filter-clear")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .tooltip("Clear filter")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.installed_ext_query.update(cx, |s, cx| {
                                                    s.set_value("", window, cx)
                                                });
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
                        .when(self.custom_theme_id.is_some() || self.icon_theme_id.is_some(), |d| {
                            d.child(
                                h_flex()
                                    .flex_wrap()
                                    .px_2p5()
                                    .py_1p5()
                                    .radius_control()
                                    .bg(c::surface())
                                    .border_1()
                                    .border_color(c::border())
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_meta()
                                            .text_color(c::text_muted())
                                            .child("Extension theme / icon pack active."),
                                    )
                                    .when(self.custom_theme_id.is_some(), |r| {
                                        r.child(
                                            Button::new("ext-reset-theme")
                                                .ghost()
                                                .xsmall()
                                                .label("Reset to One Dark")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_theme(c::AppTheme::OneDark, cx);
                                                })),
                                        )
                                    })
                                    .when(self.icon_theme_id.is_some(), |r| {
                                        r.child(
                                            Button::new("ext-reset-icons")
                                                .ghost()
                                                .xsmall()
                                                .label("Reset Icons")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_icon_theme(None, cx);
                                                })),
                                        )
                                    }),
                            )
                        })
                        .when(filtered_installed.is_empty(), |d| {
                            d.child(
                                div()
                                    .py_4()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(format!(
                                        "No installed extensions match \"{inst_filter}\"."
                                    )),
                            )
                        })
                        .children(filtered_installed.into_iter().enumerate().map(|(ix, ext)| {
                            let id_details = ext.id.clone();
                            let dir_details = ext.install_dir.clone();
                            let id_toggle = ext.id.clone();
                            let id_confirm = ext.id.clone();
                            let id_remove = ext.id.clone();
                            let next_enabled = !ext.enabled;
                            let is_expanded =
                                self.expanded_extension_id.as_deref() == Some(ext.id.as_str());
                            let awaiting_runtime_confirm =
                                self.pending_runtime_ext_enable.as_deref() == Some(ext.id.as_str())
                                    && !ext.enabled
                                    && ext.main_entry.is_some();
                            let confirm_name = ext.name.clone();
                            let confirm_entry = ext.main_entry.clone().unwrap_or_default();
                            let runtime_badge = if !ext.enabled && ext.main_entry.is_some() {
                                ("JS Host (Disabled)", c::yellow())
                            } else if !ext.enabled {
                                ("Disabled", c::text_placeholder())
                            } else if ext.main_entry.is_some() {
                                ("JS Host Runtime", c::green())
                            } else {
                                ("Static", c::text_muted())
                            };
                            let readme_preview = if is_expanded {
                                self.ext_readme_cache
                                    .get(&ext.id)
                                    .and_then(|v| v.as_ref())
                                    .cloned()
                            } else {
                                None
                            };
                            v_flex()
                                .id(("ext-inst", ix))
                                .p_2p5()
                                .gap_1p5()
                                .radius_surface()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::border())
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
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
                                                                .text_body()
                                                                .font_semibold()
                                                                .text_color(if ext.enabled {
                                                                    c::text()
                                                                } else {
                                                                    c::text_placeholder()
                                                                })
                                                                .child(ext.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .px_1p5()
                                                                .radius_control()
                                                                .bg(c::element())
                                                                .text_meta()
                                                                .text_color(c::accent())
                                                                .child(ext.source.short_badge()),
                                                        )
                                                        .child(
                                                            div()
                                                                .px_1p5()
                                                                .radius_control()
                                                                .bg(c::bg())
                                                                .text_meta()
                                                                .text_color(runtime_badge.1)
                                                                .child(runtime_badge.0),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_meta()
                                                                .text_color(c::text_subtle())
                                                                .child(format!(
                                                                    "v{} · by {}",
                                                                    ext.version, ext.author
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_meta()
                                                        .text_color(c::text_muted())
                                                        .truncate()
                                                        .child(ext.description.clone()),
                                                ),
                                        )
                                        .child(
                                            Button::new(("ext-details", ix))
                                                .ghost()
                                                .xsmall()
                                                .label(if is_expanded { "Hide" } else { "Details" })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if this.expanded_extension_id.as_deref()
                                                        == Some(id_details.as_str())
                                                    {
                                                        this.expanded_extension_id = None;
                                                    } else {
                                                        this.expanded_extension_id =
                                                            Some(id_details.clone());
                                                        if !this
                                                            .ext_readme_cache
                                                            .contains_key(&id_details)
                                                        {
                                                            let ext_id = id_details.clone();
                                                            let install_dir = dir_details.clone();
                                                            let (tx, rx) =
                                                                futures::channel::oneshot::channel(
                                                                );
                                                            std::thread::spawn(move || {
                                                                let _ = tx.send(
                                                                    read_extension_readme_excerpt(
                                                                        &install_dir,
                                                                    ),
                                                                );
                                                            });
                                                            cx.spawn(async move |this, cx| {
                                                                let Ok(excerpt) = rx.await else {
                                                                    return;
                                                                };
                                                                let _ = this.update(
                                                                    cx,
                                                                    |this, cx| {
                                                                        this.ext_readme_cache
                                                                            .insert(
                                                                                ext_id, excerpt,
                                                                            );
                                                                        cx.notify();
                                                                    },
                                                                );
                                                            })
                                                            .detach();
                                                        }
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new(("ext-toggle", ix))
                                                .ghost()
                                                .xsmall()
                                                .label(if ext.enabled { "Disable" } else { "Enable" })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.request_toggle_extension_enabled(
                                                        id_toggle.clone(),
                                                        next_enabled,
                                                        cx,
                                                    );
                                                })),
                                        )
                                        .child(
                                            Button::new(("ext-uninstall", ix))
                                                .ghost()
                                                .xsmall()
                                                .label("Uninstall")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.remove_extension(id_remove.clone(), cx);
                                                })),
                                        ),
                                )
                                .when(awaiting_runtime_confirm, |card| {
                                    card.child(
                                        v_flex()
                                            .mt_1()
                                            .p_2()
                                            .gap_1p5()
                                            .rounded_md()
                                            .bg(c::bg())
                                            .border_1()
                                            .border_color(c::yellow())
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(c::yellow())
                                                    .child("Security Warning — Unsandboxed Code Execution"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(c::text_muted())
                                                    .child(format!(
                                                        "Enabling \"{confirm_name}\" runs its JavaScript entrypoint ({confirm_entry}) in the Node.js Extension Host with your user account's full filesystem and network access. Only enable runtime extensions from publishers you trust."
                                                    )),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_1p5()
                                                    .child(
                                                        Button::new(("ext-confirm-runtime", ix))
                                                            .primary()
                                                            .xsmall()
                                                            .label("Trust & Enable Runtime")
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.confirm_enable_runtime_extension(
                                                                        id_confirm.clone(),
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        Button::new(("ext-cancel-runtime", ix))
                                                            .ghost()
                                                            .xsmall()
                                                            .label("Cancel")
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.pending_runtime_ext_enable =
                                                                        None;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                    ),
                                            ),
                                    )
                                })
                                .when(is_expanded, |card| {
                                    let mut summary = Vec::new();
                                    if !ext.themes.is_empty() {
                                        summary.push(format!("{} color theme(s)", ext.themes.len()));
                                    }
                                    if !ext.icon_themes.is_empty() {
                                        summary
                                            .push(format!("{} icon theme(s)", ext.icon_themes.len()));
                                    }
                                    if !ext.file_associations.is_empty() {
                                        summary.push(format!(
                                            "{} file association(s)",
                                            ext.file_associations.len()
                                        ));
                                    }
                                    if ext.snippet_count > 0 {
                                        summary.push(format!("{} snippet pack(s)", ext.snippet_count));
                                    }
                                    if let Some(entry) = &ext.main_entry {
                                        summary.push(format!("Entrypoint: {entry}"));
                                    }
                                    card.child(
                                        v_flex()
                                            .mt_1()
                                            .p_2()
                                            .gap_1()
                                            .radius_control()
                                            .bg(c::bg())
                                            .border_1()
                                            .border_color(c::border())
                                            .text_meta()
                                            .child(
                                                div()
                                                    .text_color(c::text_muted())
                                                    .child(format!("ID: {}", ext.id)),
                                            )
                                            .when(!summary.is_empty(), |box_el| {
                                                box_el.child(
                                                    div()
                                                        .text_color(c::text_subtle())
                                                        .child(summary.join(" · ")),
                                                )
                                            })
                                            .when(!ext.repository.is_empty(), |box_el| {
                                                box_el.child(
                                                    div()
                                                        .text_color(c::accent())
                                                        .truncate()
                                                        .child(ext.repository.clone()),
                                                )
                                            })
                                            .when_some(readme_preview, |box_el, readme| {
                                                box_el.child(
                                                    div()
                                                        .pt_1()
                                                        .border_t_1()
                                                        .border_color(c::border())
                                                        .text_color(c::text_muted())
                                                        .child(readme),
                                                )
                                            }),
                                    )
                                })
                                .when(!ext.file_associations.is_empty(), |card| {
                                    let exts: Vec<String> = ext
                                        .file_associations
                                        .iter()
                                        .take(10)
                                        .map(|(e, l)| format!(".{e}→{l}"))
                                        .collect();
                                    card.child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_subtle())
                                            .child(format!("File types: {}", exts.join("  "))),
                                    )
                                })
                                .when(ext.enabled && !ext.themes.is_empty(), |card| {
                                    card.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .pt_0p5()
                                            .children(ext.themes.iter().enumerate().map(
                                                |(tix, theme)| {
                                                    let tid = theme.id.clone();
                                                    let active = self.custom_theme_id.as_deref()
                                                        == Some(tid.as_str());
                                                    let swatch = rgb(theme.palette.accent);
                                                    let bg_dot = rgb(theme.palette.editor_dark);
                                                    h_flex()
                                                        .id(("ext-inst-theme", ix * 1024 + tix))
                                                        .gap_1()
                                                        .items_center()
                                                        .px_2()
                                                        .py_0p5()
                                                        .radius_control()
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .border_color(if active {
                                                            c::accent()
                                                        } else {
                                                            c::border_strong()
                                                        })
                                                        .bg(if active {
                                                            c::element_selected()
                                                        } else {
                                                            c::bg()
                                                        })
                                                        .hover(|s| s.bg(c::element_hover()))
                                                        .child(
                                                            div()
                                                                .size(px(10.))
                                                                .rounded_full()
                                                                .bg(bg_dot)
                                                                .border_1()
                                                                .border_color(swatch),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_meta()
                                                                .text_color(if active {
                                                                    c::text()
                                                                } else {
                                                                    c::text_muted()
                                                                })
                                                                .child(if active {
                                                                    format!("✓ {}", theme.name)
                                                                } else {
                                                                    format!("Apply {}", theme.name)
                                                                }),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.set_custom_theme(
                                                                    tid.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            )),
                                    )
                                })
                                .when(ext.enabled && !ext.icon_themes.is_empty(), |card| {
                                    card.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .pt_0p5()
                                            .children(ext.icon_themes.iter().enumerate().map(
                                                |(iix, itheme)| {
                                                    let tid = itheme.id.clone();
                                                    let active = self.icon_theme_id.as_deref()
                                                        == Some(tid.as_str());
                                                    h_flex()
                                                        .id(("ext-inst-icon", ix * 1024 + iix))
                                                        .gap_1()
                                                        .items_center()
                                                        .px_2()
                                                        .py_0p5()
                                                        .radius_control()
                                                        .cursor_pointer()
                                                        .border_1()
                                                        .border_color(if active {
                                                            c::accent()
                                                        } else {
                                                            c::border_strong()
                                                        })
                                                        .bg(if active {
                                                            c::element_selected()
                                                        } else {
                                                            c::bg()
                                                        })
                                                        .hover(|s| s.bg(c::element_hover()))
                                                        .child(
                                                            Icon::new(IconName::FolderOpen)
                                                                .xsmall()
                                                                .text_color(if active {
                                                                    c::accent()
                                                                } else {
                                                                    c::text_muted()
                                                                }),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_meta()
                                                                .text_color(if active {
                                                                    c::text()
                                                                } else {
                                                                    c::text_muted()
                                                                })
                                                                .child(if active {
                                                                    format!(
                                                                        "✓ Icons: {}",
                                                                        itheme.name
                                                                    )
                                                                } else {
                                                                    format!(
                                                                        "Apply Icons: {}",
                                                                        itheme.name
                                                                    )
                                                                }),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.set_icon_theme(
                                                                    Some(tid.clone()),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            )),
                                    )
                                })
                        }))
                        .into_any_element()
                }
            }
            ExtensionsTab::VelumPlugins => v_flex()
                .gap_2()
                .child(
                    div()
                        .text_meta()
                        .text_color(c::text_subtle())
                        .child("Install sandboxed Velum command plugins (velum-plugin.json + index.js) from any public GitHub repository."),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Textarea::new(&self.plugin_repo_input).appearance(true)),
                        )
                        .child(
                            Button::new("velum-plugin-preview")
                                .primary()
                                .small()
                                .disabled(self.plugin_busy)
                                .label(if self.plugin_busy { "Checking…" } else { "Review GitHub Repo" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.preview_velum_plugin(cx);
                                })),
                        ),
                )
                .when_some(self.plugin_preview.clone(), |d, preview| {
                    let perms = if preview.manifest.permissions.is_empty() {
                        "None".to_owned()
                    } else {
                        preview.manifest.permissions.join(", ")
                    };
                    let cmds: Vec<String> = preview
                        .manifest
                        .commands
                        .iter()
                        .map(|c| c.title.clone())
                        .collect();
                    d.child(
                        v_flex()
                            .p_2p5()
                            .gap_1p5()
                            .radius_surface()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::accent())
                            .child(
                                div()
                                    .text_body()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(format!(
                                        "{} v{} by {}",
                                        preview.manifest.name,
                                        preview.manifest.version,
                                        preview.manifest.author
                                    )),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(preview.manifest.description.clone()),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(format!(
                                        "Permissions: {perms} · Commands: {}",
                                        cmds.join(", ")
                                    )),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("velum-plugin-confirm")
                                            .primary()
                                            .small()
                                            .disabled(self.plugin_busy)
                                            .label("Install Plugin")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.install_velum_plugin(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("velum-plugin-cancel")
                                            .ghost()
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.plugin_preview = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                })
                .when(self.velum_plugins.is_empty(), |d| {
                    d.child(
                        div()
                            .py_4()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child("No Velum command plugins installed yet."),
                    )
                })
                .children(self.velum_plugins.iter().enumerate().map(|(ix, plugin)| {
                    let id_toggle = plugin.manifest.id.clone();
                    let id_remove = plugin.manifest.id.clone();
                    let next_enabled = !plugin.enabled;
                    h_flex()
                        .id(("vplugin-row", ix))
                        .p_2p5()
                        .gap_2()
                        .items_center()
                        .radius_surface()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_body()
                                        .font_semibold()
                                        .text_color(if plugin.enabled {
                                            c::text()
                                        } else {
                                            c::text_placeholder()
                                        })
                                        .child(format!(
                                            "{} v{}",
                                            plugin.manifest.name, plugin.manifest.version
                                        )),
                                )
                                .child(
                                    div()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .truncate()
                                        .child(plugin.manifest.description.clone()),
                                ),
                        )
                        .child(
                            Button::new(("vplugin-toggle", ix))
                                .ghost()
                                .xsmall()
                                .label(if plugin.enabled { "Disable" } else { "Enable" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_velum_plugin(id_toggle.clone(), next_enabled, cx);
                                })),
                        )
                        .child(
                            Button::new(("vplugin-remove", ix))
                                .ghost()
                                .xsmall()
                                .label("Remove")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_velum_plugin(id_remove.clone(), cx);
                                })),
                        )
                }))
                .child(
                    h_flex()
                        .pt_3()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .font_semibold()
                                .text_color(c::text_muted())
                                .child("CURATED VELUM PLUGIN CATALOG"),
                        )
                        .child(
                            Button::new("vplugin-catalog-refresh")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label("Refresh Catalog")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.load_plugin_catalog(true, cx);
                                })),
                        ),
                )
                .when_some(self.plugin_catalog.clone(), |d, view| {
                    let installed_plugin_ids: std::collections::HashSet<&str> = self
                        .velum_plugins
                        .iter()
                        .map(|p| p.manifest.id.as_str())
                        .collect();
                    d.when_some(view.notice, |d, n| {
                        d.child(div().text_xs().text_color(c::yellow()).child(n))
                    })
                    .children(view.catalog.plugins.into_iter().enumerate().map(|(ix, entry)| {
                        let already = installed_plugin_ids.contains(entry.manifest.id.as_str());
                        let repo = entry.repository.clone();
                        let commit = Some(entry.commit.clone());
                        h_flex()
                            .id(("vplugin-cat", ix))
                            .p_2p5()
                            .gap_2()
                            .items_center()
                            .rounded_lg()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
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
                                                    .text_sm()
                                                    .font_semibold()
                                                    .text_color(c::text())
                                                    .child(format!(
                                                        "{} v{}",
                                                        entry.manifest.name, entry.manifest.version
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(c::text_placeholder())
                                                    .child(entry.repository),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c::text_muted())
                                            .truncate()
                                            .child(entry.manifest.description),
                                    ),
                            )
                            .child(
                                Button::new(("vplugin-cat-review", ix))
                                    .small()
                                    .disabled(self.plugin_busy)
                                    .label(if already { "Update / Review" } else { "Review" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.preview_velum_plugin_repo(
                                            repo.clone(),
                                            commit.clone(),
                                            cx,
                                        );
                                    })),
                            )
                    }))
                })
                .into_any_element(),
            ExtensionsTab::Skills => {
                let installed_skill_ids: std::collections::HashSet<&str> = self
                    .velum_skills
                    .iter()
                    .map(|s| s.manifest.id.as_str())
                    .collect();
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child("Reusable Markdown instruction packs for the Velum agent. Attach enabled skills per conversation from the composer's Skills menu."),
                            )
                            .child(
                                Button::new("skill-new-local")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label(if self.skill_local_open {
                                        "Close Editor"
                                    } else {
                                        "New Local Skill"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.skill_local_open = !this.skill_local_open;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("skill-catalog-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .label("Refresh Catalog")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.load_skill_catalog(true, cx);
                                    })),
                            ),
                    )
                    .when(self.skill_local_open, |d| {
                        d.child(
                            v_flex()
                                .p_2p5()
                                .gap_2()
                                .rounded_lg()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::accent())
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(c::text_muted())
                                        .child("CREATE LOCAL SKILL"),
                                )
                                .child(Textarea::new(&self.skill_local_name).appearance(true))
                                .child(Textarea::new(&self.skill_local_desc).appearance(true))
                                .child(
                                    div()
                                        .min_h(px(110.))
                                        .child(Textarea::new(&self.skill_local_body).appearance(true)),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            Button::new("skill-local-save")
                                                .primary()
                                                .small()
                                                .label("Save Local Skill")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.save_local_skill(window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("skill-local-cancel")
                                                .ghost()
                                                .small()
                                                .label("Cancel")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.skill_local_open = false;
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Textarea::new(&self.skill_repo_input).appearance(true)),
                            )
                            .child(
                                Button::new("skill-repo-review")
                                    .small()
                                    .disabled(self.skill_busy)
                                    .label(if self.skill_busy { "Checking…" } else { "Review Repo" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preview_velum_skill(cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Textarea::new(&self.skill_search_input).appearance(true)),
                            )
                            .child(
                                Button::new("skill-gh-search")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Search)
                                    .disabled(self.skill_busy)
                                    .label("Search GitHub")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.search_github_skills(cx);
                                    })),
                            ),
                    )
                    .when_some(self.skill_preview.clone(), |d, preview| {
                        let body_excerpt = super::excerpt(&preview.body, 320);
                        d.child(
                            v_flex()
                                .p_2p5()
                                .gap_1p5()
                                .rounded_lg()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::accent())
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .child(format!(
                                            "{} v{} by {} ({} bytes)",
                                            preview.manifest.name,
                                            preview.manifest.version,
                                            preview.manifest.author,
                                            preview.bytes
                                        )),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c::text_muted())
                                        .child(preview.manifest.description),
                                )
                                .child(
                                    div()
                                        .p_2()
                                        .rounded_md()
                                        .bg(c::bg())
                                        .border_1()
                                        .border_color(c::border())
                                        .text_xs()
                                        .text_color(c::text_muted())
                                        .child(body_excerpt),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            Button::new("skill-install-confirm")
                                                .primary()
                                                .small()
                                                .disabled(self.skill_busy)
                                                .label("Install Skill")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.install_velum_skill(cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("skill-install-cancel")
                                                .ghost()
                                                .small()
                                                .label("Cancel")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.skill_preview = None;
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                    })
                    .when(!self.skill_github_results.is_empty(), |d| {
                        d.child(
                            div()
                                .pt_2()
                                .text_xs()
                                .font_semibold()
                                .text_color(c::text_muted())
                                .child("GITHUB SEARCH RESULTS"),
                        )
                        .children(self.skill_github_results.iter().enumerate().map(|(ix, item)| {
                            let repo = item.repository.clone();
                            h_flex()
                                .id(("skill-gh-res", ix))
                                .p_2()
                                .gap_2()
                                .items_center()
                                .rounded_md()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::border())
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_medium()
                                                .text_color(c::text())
                                                .child(format!(
                                                    "{}  ★ {}",
                                                    item.repository, item.stars
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(c::text_muted())
                                                .truncate()
                                                .child(item.description.clone()),
                                        ),
                                )
                                .child(
                                    Button::new(("skill-gh-review", ix))
                                        .small()
                                        .disabled(self.skill_busy)
                                        .label("Review")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.preview_velum_skill_repo(repo.clone(), None, cx);
                                        })),
                                )
                        }))
                    })
                    .child(
                        div()
                            .pt_2()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child("INSTALLED SKILLS"),
                    )
                    .when(self.velum_skills.is_empty(), |d| {
                        d.child(
                            div()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child("No skills installed yet — install one from the catalog below or create a local skill."),
                        )
                    })
                    .children(self.velum_skills.iter().enumerate().map(|(ix, skill)| {
                        let id_toggle = skill.manifest.id.clone();
                        let id_remove = skill.manifest.id.clone();
                        let next_enabled = !skill.enabled;
                        let origin_label = match &skill.origin {
                            Some(o) => o.repository.clone(),
                            None => "Local".into(),
                        };
                        h_flex()
                            .id(("vskill-row", ix))
                            .p_2p5()
                            .gap_2()
                            .items_center()
                            .rounded_lg()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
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
                                                    .text_sm()
                                                    .font_semibold()
                                                    .text_color(if skill.enabled {
                                                        c::text()
                                                    } else {
                                                        c::text_placeholder()
                                                    })
                                                    .child(format!(
                                                        "{} v{}",
                                                        skill.manifest.name, skill.manifest.version
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .bg(c::element())
                                                    .text_xs()
                                                    .text_color(c::text_muted())
                                                    .child(origin_label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c::text_muted())
                                            .truncate()
                                            .child(skill.manifest.description.clone()),
                                    ),
                            )
                            .child(
                                Button::new(("vskill-toggle", ix))
                                    .ghost()
                                    .xsmall()
                                    .label(if skill.enabled { "Disable" } else { "Enable" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_velum_skill(id_toggle.clone(), next_enabled, cx);
                                    })),
                            )
                            .child(
                                Button::new(("vskill-remove", ix))
                                    .ghost()
                                    .xsmall()
                                    .label("Remove")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_velum_skill(id_remove.clone(), cx);
                                    })),
                            )
                    }))
                    .child(
                        div()
                            .pt_3()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child("CURATED SKILL CATALOG"),
                    )
                    .when_some(self.skill_catalog.clone(), |d, view| {
                        d.when_some(view.notice, |d, n| {
                            d.child(div().text_xs().text_color(c::yellow()).child(n))
                        })
                        .children(view.catalog.skills.into_iter().enumerate().map(|(ix, entry)| {
                            let already = installed_skill_ids.contains(entry.manifest.id.as_str());
                            let repo = entry.repository.clone();
                            let commit = Some(entry.commit.clone());
                            h_flex()
                                .id(("vskill-cat", ix))
                                .p_2p5()
                                .gap_2()
                                .items_center()
                                .rounded_lg()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::border())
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
                                                        .text_sm()
                                                        .font_semibold()
                                                        .text_color(c::text())
                                                        .child(format!(
                                                            "{} v{}",
                                                            entry.manifest.name,
                                                            entry.manifest.version
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(c::text_placeholder())
                                                        .child(entry.repository),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(c::text_muted())
                                                .truncate()
                                                .child(entry.manifest.description),
                                        ),
                                )
                                .child(
                                    Button::new(("vskill-cat-review", ix))
                                        .small()
                                        .disabled(self.skill_busy)
                                        .label(if already { "Update / Review" } else { "Review" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.preview_velum_skill_repo(
                                                repo.clone(),
                                                commit.clone(),
                                                cx,
                                            );
                                        })),
                                )
                        }))
                    })
                    .into_any_element()
            }
        };

        let content = v_flex()
            .id("extensions-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_2p5()
            .child(header)
            .when_some(notice, |d, n| d.child(n))
            .child(body)
            .into_any_element();
        self.panel_frame("Extensions & Plugins", content, cx)
    }
}

/// Reads the first ~18 lines of an installed extension's `README.md` (if present)
/// for the inline Details drawer.
fn read_extension_readme_excerpt(install_dir: &str) -> Option<String> {
    if install_dir.trim().is_empty() {
        return None;
    }
    let dir = std::path::Path::new(install_dir);
    let candidate = [
        "README.md",
        "readme.md",
        "extension/README.md",
        "extension/readme.md",
    ]
    .into_iter()
    .map(|name| dir.join(name))
    .find(|p| p.is_file())?;
    let raw = std::fs::read_to_string(candidate).ok()?;
    let excerpt: Vec<&str> = raw.lines().take(18).collect();
    let trimmed = excerpt.join("\n").trim().to_owned();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}
