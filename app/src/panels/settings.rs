//! Shell & IDE Settings panel (Categorized: Providers & Auth, GitHub & Integrations,
//! Appearance, Editor & LSP, Languages & Toolchains, Workspace & Updates, Shortcuts).
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use super::excerpt;
use crate::backend::Provider;
use crate::workspace::{ActiveOAuthFlow, OAuthTarget};
use crate::{palette as c, SettingsCategory, ViewKind, Workspace, MONO};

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
        let backend_line = match &self.backend {
            crate::Backend::Starting => "Agent backend starting…".into(),
            crate::Backend::Ready { .. } => {
                format!("Agent backend ready · {}", self.active_provider().label())
            }
            crate::Backend::Failed(error) => format!("Agent backend failed: {error}"),
        };

        let query = self
            .settings_query
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let active_cat = self.settings_category;

        let show_providers = settings_section_visible(
            active_cat,
            SettingsCategory::ProvidersAuth,
            &query,
            "provider providers auth authentication login sign in oauth api key account claude codex antigravity subq muse opencode mimo bonsai sillytavern default model",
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
            "mcp agent tools bridge browser screenshot native control swarm permissions diagnostics workspace access probe",
        );
        let show_remote = settings_section_visible(
            active_cat,
            SettingsCategory::RemoteAccess,
            &query,
            "remote mobile companion lan wifi tailscale tunnel cloudflare usb adb pair device qr",
        );
        let show_theme = settings_section_visible(
            active_cat,
            SettingsCategory::Appearance,
            &query,
            "theme color dark light appearance",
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
            "languages lsp toolchains language server install rust python typescript luau roblox go zig",
        );
        let show_editor = settings_section_visible(
            active_cat,
            SettingsCategory::EditorLsp,
            &query,
            "editor lsp format on save soft wrap font size zoom tab size auto save indent split",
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
            "updates version github releases auto check download",
        );
        let show_backend = settings_section_visible(
            active_cat,
            SettingsCategory::WorkspaceUpdates,
            &query,
            "backend runner appearance json",
        );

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
        let show_shortcuts = if query.is_empty() {
            active_cat == SettingsCategory::All || active_cat == SettingsCategory::Shortcuts
        } else {
            !visible_shortcuts.is_empty()
        };

        let any_section = show_providers
            || show_integrations
            || show_approvals
            || show_tools_mcp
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

        let top_bar = v_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(c::border())
            .bg(c::surface())
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        h_flex()
                            .flex_1()
                            .gap_1p5()
                            .px_2()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .child(
                                Icon::new(IconName::Search)
                                    .xsmall()
                                    .text_color(c::text_placeholder()),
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
                    )
                    .when(!query.is_empty(), |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child("Searching all categories"),
                        )
                    }),
            )
            .child(
                h_flex().flex_wrap().gap_1p5().children(
                    SettingsCategory::ALL
                        .into_iter()
                        .enumerate()
                        .map(|(ix, cat)| {
                            let active = query.is_empty() && active_cat == cat;
                            div()
                                .id(("settings-cat", ix))
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .border_1()
                                .border_color(if active { c::accent() } else { c::border() })
                                .bg(if active {
                                    c::element_selected()
                                } else {
                                    c::bg()
                                })
                                .text_xs()
                                .font_medium()
                                .text_color(if active { c::text() } else { c::text_muted() })
                                .cursor_pointer()
                                .hover(|s| s.bg(c::element_hover()))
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
                                    } else if cat == SettingsCategory::RemoteAccess {
                                        this.refresh_remote_status(cx);
                                    }
                                    cx.notify();
                                }))
                                .child(cat.label())
                        }),
                ),
            );

        let section = |title: &'static str| {
            div()
                .pt_3()
                .text_xs()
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
                    .text_xs()
                    .text_color(c::text_muted())
                    .child(format!("No settings match \"{query}\".")),
            );
        }

        let oauth_running = self
            .active_oauth
            .as_ref()
            .is_some_and(|flow| flow.is_running());

        if show_providers {
            let provider_cards: Vec<AnyElement> = Provider::ALL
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
                    let claude_logged_in = self
                        .auth_overview
                        .claude
                        .as_ref()
                        .is_some_and(|s| s.logged_in);
                    let codex_logged_in = self.auth_overview.codex.logged_in;
                    let muse_signed_in = self.auth_overview.muse.signed_in;
                    let opencode_signed_in = self.auth_overview.opencode.signed_in;
                    let mimo_signed_in = self.auth_overview.mimo.signed_in;

                    let mut card = v_flex()
                        .id(("settings-provider-card", ix))
                        .p_2p5()
                        .gap_2()
                        .rounded_md()
                        .bg(c::surface())
                        .border_1()
                        .border_color(if selected {
                            c::accent()
                        } else {
                            c::border()
                        });

                    // Top row: provider identity, command pill, auth kind pill, live status badge, Default + Docs.
                    card = card.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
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
                                    c::text_placeholder()
                                }),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(c::text())
                                    .child(provider.label()),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(c::element())
                                    .font_family(MONO)
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .child(provider.command()),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::border())
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child(provider.auth_kind_label()),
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
                                    .child(div().size(px(6.)).rounded_full().bg(auth_color))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(auth_color)
                                            .child(auth_label),
                                    ),
                            )
                            .child(div().flex_1())
                            .child({
                                let btn = Button::new(("settings-provider-default", ix))
                                    .xsmall()
                                    .label(if selected { "Default" } else { "Set Default" });
                                let btn = if selected { btn.primary() } else { btn.ghost() };
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_default_provider(provider, cx);
                                }))
                            })
                            .child(
                                Button::new(("settings-provider-docs", ix))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .label("Docs")
                                    .tooltip(provider.setup_url())
                                    .on_click(move |_, _, _| {
                                        crate::workspace::open_external_url(provider.setup_url());
                                    }),
                            ),
                    );

                    // Missing CLI hint when not found in PATH.
                    if cli_installed_opt == Some(false) {
                        card = card.child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child(provider.missing()),
                        );
                    }

                    // Per-provider inline authentication controls.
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
                            card = card.child(row);
                            if let Some(flow) = active_flow {
                                card = card.child(self.render_oauth_status_box(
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
                            card = card.child(
                                h_flex().gap_1p5().items_center().child(agy_btn.on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.start_antigravity_login(cx);
                                    }),
                                )),
                            );
                            if let Some(flow) = active_flow {
                                card = card.child(self.render_oauth_status_box(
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
                            card = card.child(row);
                            if let Some(flow) = active_flow {
                                card = card.child(self.render_oauth_status_box(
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
                            card = card.child(row);
                            if let Some(flow) = active_flow {
                                card = card.child(self.render_oauth_status_box(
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
                            card = card.child(row);
                            if let Some(flow) = active_flow {
                                card = card.child(self.render_oauth_status_box(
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
                            row = row.child(oc_btn.on_click(cx.listener(|this, _, window, cx| {
                                this.launch_provider_cli_login(Provider::OpenCode, window, cx);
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
                            card = card.child(row).child(
                                div()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child("Interactive multi-provider OAuth & API menu (Anthropic, OpenAI, GitHub Copilot, OpenRouter, or shared SubQ key)."),
                            );
                        }
                        Provider::SubQ => {
                            let has_saved = self.auth_overview.subq.source == "settings";
                            card = card
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_1()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_md()
                                                .border_1()
                                                .border_color(c::border_strong())
                                                .bg(c::bg())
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
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child("SubQ uses API keys (no OAuth). Stored encrypted in subq.json and automatically shared with OpenCode."),
                                );
                        }
                        Provider::Bonsai | Provider::SillyTavern if cli_installed => {
                            card = card.child(
                                div()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child("Runs locally on your machine — no cloud OAuth sign-in required."),
                            );
                        }
                        _ => {}
                    }

                    card.into_any_element()
                })
                .collect();

            body = body
                .child(section("PROVIDERS & AUTHENTICATION"))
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
                                .child(format!(
                                    "{installed_count}/{} provider CLIs detected · Default: {}. Credentials stay encrypted or in each CLI's native keyring.",
                                    Provider::ALL.len(),
                                    self.provider.label()
                                )),
                        )
                        .child(
                            Button::new("settings-auth-refresh")
                                .ghost()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label(if self.auth_loading {
                                    "Checking…"
                                } else {
                                    "Refresh Auth"
                                })
                                .disabled(self.auth_loading)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_provider_auth(cx);
                                })),
                        )
                        .child(
                            Button::new("settings-auth-colab")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Cpu)
                                .label("Google Colab")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_view(ViewKind::Colab, cx);
                                })),
                        ),
                )
                .when_some(self.auth_notice.clone(), |d, (msg, is_err)| {
                    d.child(
                        h_flex()
                            .px_2p5()
                            .py_1p5()
                            .gap_2()
                            .rounded_md()
                            .bg(c::surface())
                            .border_1()
                            .border_color(if is_err { c::red() } else { c::green() })
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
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
                    )
                })
                .children(provider_cards);
        }

        if show_integrations {
            let gh = &self.auth_overview.github;
            let gh_oauth_flow = self
                .active_oauth
                .as_ref()
                .filter(|f| f.target == OAuthTarget::GitHub)
                .cloned();
            let (gh_label, gh_color) = match gh.active_source.as_str() {
                "cli" => {
                    let acct = gh
                        .cli_account
                        .as_deref()
                        .map(|a| format!(" · @{a}"))
                        .unwrap_or_default();
                    (format!("Connected{acct} (gh OAuth)"), c::green())
                }
                "pat" => {
                    let acct = gh
                        .cli_account
                        .as_deref()
                        .map(|a| format!(" · @{a}"))
                        .unwrap_or_default();
                    (format!("PAT Saved{acct} (encrypted)"), c::green())
                }
                "env" => ("Connected (GITHUB_TOKEN env)".into(), c::green()),
                _ => ("Not connected".into(), c::yellow()),
            };
            let has_colab = self
                .installed_extensions
                .iter()
                .any(|ext| ext.enabled && ext.id.eq_ignore_ascii_case("google.colab"));
            let (colab_label, colab_color) = if !self.colab_node_available {
                ("Node.js v18+ Required", c::red())
            } else if !has_colab {
                ("Not enabled yet", c::yellow())
            } else if !self.kernel_listing.servers.is_empty() {
                ("Google Colab Connected", c::green())
            } else {
                ("Ready · DPAPI-secured OAuth", c::accent())
            };

            let mut gh_card = v_flex()
                .p_2p5()
                .gap_2()
                .rounded_md()
                .bg(c::surface())
                .border_1()
                .border_color(c::border())
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .text_color(c::text())
                                .child("GitHub Account"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(c::bg())
                                .border_1()
                                .border_color(c::border())
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child("OAuth / PAT"),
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
                                .child(div().text_xs().text_color(gh_color).child(gh_label)),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("auth-gh-open-hub")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Github)
                                .label("Open GitHub Hub")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_view(ViewKind::GitHub, cx);
                                })),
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
                gh_card = gh_card.child(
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
                        }),
                );
            }
            if let Some(flow) = gh_oauth_flow {
                gh_card = gh_card.child(self.render_oauth_status_box("github", flow, false, cx));
            }
            gh_card = gh_card
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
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
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(c::text_placeholder())
                        .child("Powers GitHub PRs, Issues, and plugin previews. Authenticate via GitHub OAuth (`gh` CLI) or save an encrypted PAT."),
                );

            body = body
                .child(section("GITHUB & CLOUD INTEGRATIONS"))
                .child(gh_card)
                .child(
                    h_flex()
                        .p_2p5()
                        .gap_2()
                        .rounded_md()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .items_center()
                        .flex_wrap()
                        .child(Icon::new(IconName::Cpu).xsmall().text_color(c::accent()))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_medium()
                                                .text_color(c::text())
                                                .child("Google Colab Runtime & OAuth"),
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
                                                .child(
                                                    div()
                                                        .size(px(6.))
                                                        .rounded_full()
                                                        .bg(colab_color),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(colab_color)
                                                        .child(colab_label),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child("Sign in to Google Colab and attach GPU/TPU runtimes inside Velum's built-in Colab Hub. Session tokens are DPAPI-encrypted."),
                                ),
                        )
                        .child(
                            Button::new("settings-open-colab-hub")
                                .small()
                                .label("Open Colab Hub")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_view(ViewKind::Colab, cx);
                                })),
                        ),
                );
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
                            this.set_approval_mode(false, cx);
                        }))
                    })
                    .child({
                        let button = Button::new("settings-auto")
                            .small()
                            .label("Auto-approve tools");
                        let button = if self.yolo { button.primary() } else { button };
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.set_approval_mode(true, cx);
                        }))
                    }),
            );
        }

        if show_tools_mcp {
            body = body
                .child(section("AGENT TOOLS, MCP BRIDGE & DIAGNOSTICS"))
                .child(self.tools_mcp_section(cx));
        }

        if show_remote {
            body = body
                .child(section("REMOTE & MOBILE COMPANION ACCESS"))
                .child(self.remote_access_section(cx));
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
                            .rounded_md()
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
                            .text_xs()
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
                                    .rounded_md()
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
                                    .text_xs()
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
        if show_toolchains {
            body = body
                .child(section("LANGUAGES & LSP TOOLCHAINS"))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(c::text_placeholder())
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
                            .rounded_md()
                            .bg(c::surface())
                            .border_1()
                            .border_color(if is_err { c::red() } else { c::green() })
                            .text_xs()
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
                        (IconName::Info, c::text_placeholder())
                    };
                    h_flex()
                        .id(("toolchain-row", ix))
                        .gap_2()
                        .px_2()
                        .py_1p5()
                        .rounded_md()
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
                                                .text_sm()
                                                .font_medium()
                                                .text_color(c::text())
                                                .child(tc.spec.name),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(c::text_placeholder())
                                                .child(tc.spec.server_name),
                                        )
                                        .when(tc.detected_in_workspace, |r| {
                                            r.child(
                                                div()
                                                    .px_1p5()
                                                    .rounded_full()
                                                    .bg(c::element_selected())
                                                    .text_xs()
                                                    .text_color(c::accent())
                                                    .child("Detected"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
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
                    .rounded_md()
                    .border_1()
                    .border_color(c::border())
                    .bg(c::surface())
                    .text_xs()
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
                        .text_xs()
                        .text_color(c::text_muted())
                        .child(self.workspace_path()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(c::text_placeholder())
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
                .child(div().text_xs().text_color(c::text_muted()).child(format!(
                    "VelumCode 2.0 · v{} · github.com/{}",
                    crate::updater::CURRENT_VERSION,
                    crate::updater::REPO_SLUG
                )))
                .child({
                    let (status_line, status_color) = match &self.update_state {
                        crate::updater::UpdateState::Idle => (
                            "Automatic GitHub Release checks run on startup.".to_owned(),
                            c::text_placeholder(),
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
                        .child(div().text_xs().text_color(status_color).child(status_line))
                        .when_some(release_notes, |d, notes| {
                            d.child(
                                div()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(c::border())
                                    .bg(c::surface())
                                    .px_2p5()
                                    .py_2()
                                    .text_xs()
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
                            .rounded_md()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .text_xs()
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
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
                .child(div().text_xs().text_color(c::text_muted()).child(backend_line))
                .child(div().text_xs().text_color(c::text_placeholder()).child("Shell settings live under settings.gpui in appearance.json, shared with the WebView app."));
        }
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .child(top_bar)
            .child(body)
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
            .p_2()
            .gap_2()
            .rounded_md()
            .bg(c::bg())
            .border_1()
            .border_color(c::accent())
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(c::text())
                            .child(flow.message),
                    )
                    .when_some(flow_url, |r, url| {
                        r.child(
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
                            .text_xs()
                            .text_color(c::text_muted())
                            .child("One-time code:"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::accent())
                            .font_family(MONO)
                            .text_sm()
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
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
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
            return ("CLI not installed".into(), c::text_placeholder());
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
                        "API Key Saved (encrypted)"
                    } else {
                        "API Key (SUBQ_API_KEY env)"
                    };
                    (label.into(), c::green())
                } else {
                    ("API key needed".into(), c::yellow())
                }
            }
            Provider::Bonsai | Provider::SillyTavern => {
                ("Local ready · No OAuth".into(), c::green())
            }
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
    active == SettingsCategory::All || active == section
}

#[cfg(test)]
mod tests {
    use super::{settings_section_matches, settings_section_visible};
    use crate::SettingsCategory;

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

    #[test]
    fn category_filtering_and_cross_category_search() {
        assert!(settings_section_visible(
            SettingsCategory::All,
            SettingsCategory::ProvidersAuth,
            "",
            "provider auth claude"
        ));
        assert!(settings_section_visible(
            SettingsCategory::ProvidersAuth,
            SettingsCategory::ProvidersAuth,
            "",
            "provider auth claude"
        ));
        assert!(!settings_section_visible(
            SettingsCategory::Appearance,
            SettingsCategory::ProvidersAuth,
            "",
            "provider auth claude"
        ));
        // Search query overrides category filter so matches in other tabs still appear.
        assert!(settings_section_visible(
            SettingsCategory::Appearance,
            SettingsCategory::ProvidersAuth,
            "claude auth",
            "provider auth claude"
        ));
        assert!(!settings_section_visible(
            SettingsCategory::ProvidersAuth,
            SettingsCategory::ProvidersAuth,
            "nonexistent",
            "provider auth claude"
        ));
    }
}
