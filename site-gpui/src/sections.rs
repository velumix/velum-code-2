//! Section views for VelumCode 2.0 built with Ely GPUI Components
//! (`Card`, `Statistic`, `TrendIndicator`, `BarChart`, `BulletChart`, `Changelog`,
//! `SearchInput`, `SegmentedControl`, `CodeBlock`, `Kbd`, `ExternalLink`, `Badge`, `Tag`).
use ely_charts::{BarChart, Bullet, BulletChart, Series};
use ely_chat::CodeBlock;
use ely_core::{
    buttons::{Button, ButtonVariant, SegmentedControl},
    data_display::{Badge, Change, Changelog, Release, Statistic, Tag, Tone, TrendIndicator},
    forms::SearchInput,
    layout::{Card, CardHeader},
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::{Caption, Code, ExternalLink, Heading, Kbd, Overline, Paragraph},
};
use gpui::{
    Context, FontWeight, IntoElement, ParentElement, Styled, Window, div, prelude::*, px, rems,
};

use crate::{
    VelumSite,
    data::{
        AI_PROVIDERS, BUNDLED_LANGUAGES, CHAT_FEATURES, FeatureCard, IDE_FEATURES,
        INSTALL_CLONE_CMD, INSTALL_PACK_CMD, INSTALL_WEB_CMD, NavSection, SECURITY_FEATURES,
        ShortcutCategory, TOOLCHAINS, WEBGPU_MOBILE_FEATURES, filter_shortcuts,
    },
    release::{ARCHITECTURE_MD_URL, RELEASES_ALL_URL, REPO_URL, SHORTCUTS_MD_URL, TOOLCHAINS_MD_URL},
};

fn render_feature_grid(features: &[FeatureCard]) -> impl IntoElement {
    div()
        .w_full()
        .grid()
        .grid_cols(2)
        .gap_4()
        .children(features.iter().map(|feat| {
            Card::new()
                .header(
                    CardHeader::new(feat.title)
                        .action(Badge::new(feat.badge).tone(Tone::Neutral)),
                )
                .child(Paragraph::new(feat.body))
        }))
}

impl VelumSite {
    pub(crate) fn render_overview(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let rel = &self.release;
        let dl_url = rel.download_url.clone();
        let rel_url = rel.release_url.clone();
        let dl_label = match &rel.installer_size_mb {
            Some(mb) => format!("Download Windows Installer ({} · {mb})", rel.tag),
            None => format!("Download Windows Installer ({})", rel.tag),
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_6()
            // Hero Header Band
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Badge::new("Rendered live in GPUI · WebGPU / WebGL2")
                                    .tone(Tone::Accent)
                                    .dot(),
                            )
                            .child(
                                Badge::new(if rel.live {
                                    format!("Live Release · {}", rel.tag)
                                } else {
                                    format!("Latest · {}", rel.tag)
                                })
                                .tone(Tone::Success),
                            )
                            .child(Badge::new("Tauri-free Single Native Binary").tone(Tone::Neutral)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(
                                gpui::img("assets/velum.svg")
                                    .size_12()
                                    .flex_none(),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(Heading::h1("VelumCode 2.0"))
                                    .child(
                                        div()
                                            .text_size(theme.text_size(TextSize::Lg))
                                            .text_color(colors.fg_muted)
                                            .child("Native Rust + GPUI Desktop IDE, Hermes-Inspired AI Chat & Multi-Bot Studio"),
                                    ),
                            ),
                    )
                    .child(Paragraph::new(
                        "One GPU-accelerated Rust desktop application (~80 MB RAM, 0.0–0.1% idle CPU at 240 Hz) combining a Zed-style code editor, 37 languages, 9 auto-installing LSPs, standalone Gojo Roblox sync, Velum Forge CAD/PBR pipeline, native wgpu shader & 3D viewport, Android GPUI companion, and 9 in-process AI providers.",
                    ))
                    // Primary decision area: ONE primary action + secondary actions
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Button::new("hero-download", dl_label)
                                    .primary()
                                    .icon(IconName::Download)
                                    .on_click(move |_, _, cx| cx.open_url(&dl_url)),
                            )
                            .child(
                                Button::new("hero-install", "Build from source")
                                    .variant(ButtonVariant::Outline)
                                    .icon(IconName::Terminal)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_section(NavSection::InstallAndArch, cx);
                                    })),
                            )
                            .child(
                                Button::new("hero-shortcuts", "Shortcuts")
                                    .variant(ButtonVariant::Ghost)
                                    .icon(IconName::Keyboard)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_section(NavSection::Shortcuts, cx);
                                    })),
                            )
                            .child(ExternalLink::new("hero-rel-notes", "Release notes", rel_url)),
                    ),
            )
            // Rolling KPI Metrics powered by Ely `Statistic` + `TrendIndicator`
            .child(
                div()
                    .w_full()
                    .grid()
                    .grid_cols(4)
                    .gap_3()
                    .child(
                        Card::new().child(
                            Statistic::new("stat-ram", "Private Memory", 80.0)
                                .prefix("~")
                                .suffix(" MB")
                                .trend(TrendIndicator::new(-0.81).down_is_good()),
                        ),
                    )
                    .child(
                        Card::new().child(
                            Statistic::new("stat-cpu", "Idle CPU @ 240 Hz", 0.1)
                                .decimals(1)
                                .suffix("%")
                                .trend(TrendIndicator::new(-0.98).down_is_good()),
                        ),
                    )
                    .child(
                        Card::new().child(
                            Statistic::new("stat-langs", "Languages + WGSL", 37.0)
                                .suffix(" grammars"),
                        ),
                    )
                    .child(
                        Card::new().child(
                            Statistic::new("stat-providers", "In-Process AI CLIs", 9.0)
                                .suffix(" providers"),
                        ),
                    ),
            )
            // Centerpiece Live Interactive GPUI Workspace Showcase
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(Overline::new("LIVE INTERACTIVE GPUI WORKSPACE PREVIEW"))
                            .child(Caption::new(
                                "Built with real GPUI + Ely Chat, Agent & Editor components",
                            )),
                    )
                    .child(self.render_ide_preview(window, cx)),
            )
    }

    pub(crate) fn render_chat_and_agents(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Overline::new("AI STUDIO & MULTI-BOT ORCHESTRATION"))
                    .child(Heading::h1("Hermes-Inspired Chat, Agents & Routines"))
                    .child(Paragraph::new(
                        "One in-process velum_code_lib backend powers 9 AI CLI providers with a calm Hermes Desktop chat flow, mid-turn steering, closed-loop self-improvement, Team Room war room, scheduled Routines, and 1-click Velum Market.",
                    )),
            )
            .child(render_feature_grid(CHAT_FEATURES))
            .child(
                Card::new()
                    .header(
                        CardHeader::new("Supported In-Process AI Providers")
                            .description("Native OAuth/API auth, persistent drafts, model catalog discovery, and per-turn MCP tool bridging"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(AI_PROVIDERS.iter().enumerate().map(|(ix, name)| {
                                Tag::new(("prov", ix), *name).tone(if ix < 4 {
                                    Tone::Accent
                                } else {
                                    Tone::Neutral
                                })
                            })),
                    ),
            )
            .child(
                div().flex().justify_end().child(
                    Button::new("goto-preview-chat", "Try interactive Chat preview")
                        .variant(ButtonVariant::Outline)
                        .icon(IconName::MessageSquare)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.preview_view = crate::data::PreviewView::Chat;
                            this.select_section(NavSection::Overview, cx);
                        })),
                ),
            )
    }

    pub(crate) fn render_ide_and_toolchains(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Overline::new("CORE DESKTOP IDE"))
                    .child(Heading::h1("Native Editor, Auto-LSPs, Gojo & Velum Forge"))
                    .child(Paragraph::new(
                        "Every language server, file watcher, Git call, Gojo sync, and Velum Forge job runs off the UI thread with CREATE_NO_WINDOW so typing stays instant at 240 Hz.",
                    )),
            )
            .child(render_feature_grid(IDE_FEATURES))
            // Auto-installing LSP Toolchains Table
            .child(
                Card::new()
                    .header(
                        CardHeader::new("Auto-Installing LSP Toolchains (9 Languages)")
                            .description("Detects workspace markers and activates LSP immediately on open tabs")
                            .action(ExternalLink::new("toolchains-md", "toolchains.md", TOOLCHAINS_MD_URL)),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .rounded(theme.radius(Radius::Md))
                            .border_1()
                            .border_color(colors.border)
                            .overflow_hidden()
                            .child(
                                div()
                                    .w_full()
                                    .px_3()
                                    .py_2()
                                    .bg(colors.sunken)
                                    .border_b_1()
                                    .border_color(colors.border)
                                    .flex()
                                    .gap_3()
                                    .text_size(theme.text_size(TextSize::Xs))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colors.fg_muted)
                                    .child(div().w_32().child("Language"))
                                    .child(div().w_48().child("Detected Markers"))
                                    .child(div().w(rems(11.)).child("Language Server"))
                                    .child(div().flex_1().child("Auto-Install")),
                            )
                            .children(TOOLCHAINS.iter().enumerate().map(
                                |(ix, (lang, markers, lsp, behavior))| {
                                    div()
                                        .w_full()
                                        .px_3()
                                        .py_2()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .when(ix > 0, |r| {
                                            r.border_t_1().border_color(colors.border)
                                        })
                                        .hover(|s| s.bg(colors.hover))
                                        .text_size(theme.text_size(TextSize::Sm))
                                        .child(
                                            div()
                                                .w_32()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(colors.fg)
                                                .child(*lang),
                                        )
                                        .child(
                                            div()
                                                .w_48()
                                                .font_family(theme.mono_family.clone())
                                                .text_size(theme.text_size(TextSize::Xs))
                                                .text_color(colors.fg_muted)
                                                .child(*markers),
                                        )
                                        .child(div().w(rems(11.)).child(Code::new(*lsp)))
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_color(colors.fg_muted)
                                                .child(*behavior),
                                        )
                                },
                            )),
                    ),
            )
            // Bundled Tree-sitter Languages
            .child(
                Card::new()
                    .header(CardHeader::new("37 Bundled Tree-sitter Grammars & WGSL"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1p5()
                            .children(BUNDLED_LANGUAGES.iter().enumerate().map(|(ix, lang)| {
                                Tag::new(("lang", ix), *lang).tone(if ix < 9 {
                                    Tone::Info
                                } else {
                                    Tone::Neutral
                                })
                            })),
                    ),
            )
    }

    pub(crate) fn render_webgpu_and_mobile(&self, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Overline::new("GPU VIEWPORT & CROSS-DEVICE GPUI"))
                    .child(Heading::h1("Native WebGPU, Mobile GPUI & Browser Canvas"))
                    .child(Paragraph::new(
                        "One Rust rendering ethos across every form factor: DirectX 12 / Vulkan wgpu viewport on Windows, native GPUI Android APK (mobile-gpui), and this very website running GPUI on WebGPU/WebGL2.",
                    )),
            )
            .child(render_feature_grid(WEBGPU_MOBILE_FEATURES))
    }

    pub(crate) fn render_performance_and_security(
        &self,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Real Ely GPU-accelerated Charts comparing VelumCode 2.0 vs WebView2!
        let ram_chart = BarChart::new("perf-ram-chart", ["Private RAM (MB)", "OS Processes"])
            .series(Series::new("VelumCode 2.0 (GPUI)", [80.0, 1.0]))
            .series(Series::new("WebView2 Shell", [430.0, 7.0]))
            .horizontal()
            .h(px(210.));

        let targets_chart = BulletChart::new("perf-targets-chart")
            .bullet(Bullet::new("Idle RAM (MB, lower better)", 80.0, 100.0).bands([120.0, 260.0, 450.0]))
            .bullet(Bullet::new("Idle CPU @ 240 Hz (%)", 0.1, 0.5).bands([1.0, 3.0, 6.0]))
            .bullet(Bullet::new("Workspace Tests Passing", 91.0, 91.0).bands([60.0, 80.0, 100.0]))
            .h(px(190.));

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Overline::new("MEASURED AT 240 HZ · CRYPTOGRAPHICALLY VERIFIED"))
                    .child(Heading::h1("Performance & Security Architecture"))
                    .child(Paragraph::new(
                        "Hover the interactive Ely GPUI charts below to inspect measured resource usage on a 240 Hz Windows display alongside our Ed25519 signing and fail-closed security invariants.",
                    )),
            )
            .child(
                div()
                    .w_full()
                    .grid()
                    .grid_cols(2)
                    .gap_4()
                    .child(
                        Card::new()
                            .header(
                                CardHeader::new("Memory & Process Footprint")
                                    .description("Single native Rust process vs 7-process WebView2 shell"),
                            )
                            .child(ram_chart),
                    )
                    .child(
                        Card::new()
                            .header(
                                CardHeader::new("Measured Runtime Budgets")
                                    .description("Demand-driven vsync sleeps completely when idle"),
                            )
                            .child(targets_chart),
                    ),
            )
            .child(render_feature_grid(SECURITY_FEATURES))
    }

    pub(crate) fn render_shortcuts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let query = self.shortcut_input.read(cx).text().to_string();
        let rows = filter_shortcuts(self.shortcut_cat, &query);
        let site = cx.entity().downgrade();

        let mut cat_seg = SegmentedControl::new("shortcut-cat-seg", self.shortcut_cat.id())
            .size(ControlSize::Sm)
            .on_change(move |val, _, cx| {
                if let Some(cat) = ShortcutCategory::from_id(val.as_ref()) {
                    let _ = site.update(cx, |this, cx| {
                        this.shortcut_cat = cat;
                        cx.notify();
                    });
                }
            });
        for cat in ShortcutCategory::ALL {
            cat_seg = cat_seg.segment(cat.id(), cat.label(), None);
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(Overline::new("KEYBOARD-FIRST WORKFLOW"))
                            .child(Heading::h1("Keyboard Shortcuts"))
                            .child(Paragraph::new(
                                "Search live with Ely SearchInput or filter by category. Every overlay in VelumCode supports Up/Down navigation, Enter to confirm, and Esc to dismiss.",
                            )),
                    )
                    .child(ExternalLink::new("shortcuts-md", "shortcuts.md", SHORTCUTS_MD_URL)),
            )
            // Interactive Ely SearchInput + Category SegmentedControl
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div().max_w(px(460.)).child(
                            SearchInput::new("shortcut-search", &self.shortcut_input)
                                .history(["new chat", "git", "lsp", "split", "terminal", "notebook"]),
                        ),
                    )
                    .child(cat_seg),
            )
            // Filtered Table
            .child(
                Card::new()
                    .header(
                        CardHeader::new(format!("{} shortcuts", rows.len()))
                            .description(if query.trim().is_empty() {
                                format!("Category: {}", self.shortcut_cat.label())
                            } else {
                                format!("Matching \"{}\" in {}", query.trim(), self.shortcut_cat.label())
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .rounded(theme.radius(Radius::Md))
                            .border_1()
                            .border_color(colors.border)
                            .overflow_hidden()
                            .when(rows.is_empty(), |box_el| {
                                box_el.child(
                                    div()
                                        .p_6()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Icon::new(IconName::SearchX)
                                                .size(IconSize::Lg)
                                                .color(colors.fg_subtle),
                                        )
                                        .child(Paragraph::new(
                                            "No shortcuts match this filter. Clear the search field or switch to All.",
                                        )),
                                )
                            })
                            .children(rows.into_iter().enumerate().map(|(ix, row)| {
                                div()
                                    .w_full()
                                    .px_3()
                                    .py_2()
                                    .flex()
                                    .items_center()
                                    .gap_4()
                                    .when(ix > 0, |r| r.border_t_1().border_color(colors.border))
                                    .hover(|s| s.bg(colors.hover))
                                    .child(div().w(rems(11.)).flex_none().child(Kbd::new(row.keystroke)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(theme.text_size(TextSize::Sm))
                                            .text_color(colors.fg)
                                            .child(row.action),
                                    )
                                    .child(
                                        Badge::new(row.category.label()).tone(
                                            if row.category == ShortcutCategory::Agent {
                                                Tone::Accent
                                            } else {
                                                Tone::Neutral
                                            },
                                        ),
                                    )
                            })),
                    ),
            )
    }

    pub(crate) fn render_install_and_arch(&self, _cx: &mut Context<Self>) -> impl IntoElement {
        let rel = &self.release;
        let dl_url = rel.download_url.clone();

        let mut latest_release = Release::new(rel.tag.clone(), rel.published_date.clone())
            .summary(if rel.signed {
                "Ed25519-signed Windows x64 installer verified automatically by the in-app auto-updater."
            } else {
                "Windows x64 per-user installer & source release."
            });
        for note in &rel.notes {
            latest_release = latest_release.change(Change::Added, note.clone());
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(Overline::new("INSTALL, RELEASE & WORKSPACE ARCHITECTURE"))
                            .child(Heading::h1("Build, Verify & Deploy"))
                            .child(Paragraph::new(
                                "Grab the signed Windows installer or build VelumCode 2.0 (and this GPUI WebAssembly website) directly from source on Rust 1.100.1.",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(ExternalLink::new("arch-md", "architecture.md", ARCHITECTURE_MD_URL))
                            .child(ExternalLink::new("all-rel", "All releases", RELEASES_ALL_URL)),
                    ),
            )
            // Live Release Changelog using Ely `Changelog`
            .child(
                Card::new()
                    .header(
                        CardHeader::new(format!("Latest Release — {}", rel.tag))
                            .description(rel.published_date.clone())
                            .action(
                                Button::new("rel-card-dl", "Download Setup.exe")
                                    .primary()
                                    .size(ControlSize::Sm)
                                    .icon(IconName::Download)
                                    .on_click(move |_, _, cx| cx.open_url(&dl_url)),
                            ),
                    )
                    .child(Changelog::new().release(latest_release)),
            )
            // Copyable CodeBlocks using Ely `CodeBlock` (with animated CopyButton!)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        Card::new()
                            .header(
                                CardHeader::new("1. Clone, Test & Build Desktop Release")
                                    .description("Unified Cargo workspace linking backend + GPUI app"),
                            )
                            .child(
                                CodeBlock::new("cmd-clone", INSTALL_CLONE_CMD).language("bash"),
                            ),
                    )
                    .child(
                        div()
                            .grid()
                            .grid_cols(2)
                            .gap_4()
                            .child(
                                Card::new()
                                    .header(
                                        CardHeader::new("2. Package Windows Installer")
                                            .description("Single-file per-user Setup.exe (no admin needed)"),
                                    )
                                    .child(
                                        CodeBlock::new("cmd-pack", INSTALL_PACK_CMD)
                                            .language("powershell"),
                                    ),
                            )
                            .child(
                                Card::new()
                                    .header(
                                        CardHeader::new("3. Run This GPUI Website Locally")
                                            .description("Compiles site-gpui/ to WebAssembly with Trunk"),
                                    )
                                    .child(
                                        CodeBlock::new("cmd-web", INSTALL_WEB_CMD)
                                            .language("bash"),
                                    ),
                            ),
                    ),
            )
            // Unified Crate Architecture
            .child(
                div()
                    .w_full()
                    .grid()
                    .grid_cols(2)
                    .gap_4()
                    .child(
                        Card::new()
                            .header(
                                CardHeader::new("app/ — Native GPUI Desktop Shell")
                                    .action(Badge::new("velum-code-2").tone(Tone::Accent)),
                            )
                            .child(Paragraph::new(
                                "main.rs, editor.rs, themes.rs, palette.rs, ui.rs, motion.rs, languages.rs, lsp.rs, toolchains.rs, explorer.rs, search.rs, diff_view.rs, preview.rs, gpu_viewport.rs, notebook.rs, terminal.rs, watcher.rs, extensions.rs, workspace/ (Chats, Bots, Routines, Team Room, Colab, GitHub), transcript.rs, tray.rs.",
                            )),
                    )
                    .child(
                        Card::new()
                            .header(
                                CardHeader::new("backend/ — Tauri-Free Headless Backend")
                                    .action(Badge::new("velum_code_lib").tone(Tone::Info)),
                            )
                            .child(Paragraph::new(
                                "9 CLI providers, per-turn MCP stdio bridge, interactive approvals & steer queues, standalone Gojo & Velum Forge modules, Routines, Velum Market, closed-loop self-improvement, Kanban, Bots, Team Room, SQLite FTS5 Memory Vault, Remote API, and Ed25519 auto-updater.",
                            )),
                    )
                    .child(
                        Card::new()
                            .header(
                                CardHeader::new("mobile-gpui/ — Android GPUI Companion")
                                    .action(Badge::new("gpui-mobile").tone(Tone::Success)),
                            )
                            .child(Paragraph::new(
                                "Native Android APK compiled with cargo-ndk + Gradle, pure-Rust TLS, bearer-authenticated Remote API, live streaming turns, mid-turn steering, Routines, and Velum Market.",
                            )),
                    )
                    .child(
                        Card::new()
                            .header(
                                CardHeader::new("site-gpui/ — This GPUI WebAssembly Site")
                                    .action(Badge::new("Ely + GPUI Web").tone(Tone::Warning)),
                            )
                            .child(Paragraph::new(
                                "Pure Rust website compiled to wasm32-unknown-unknown with GPUI 0.3.16 + Ely GPUI Components, rendered onto a single WebGPU / WebGL2 canvas and deployed via GitHub Pages.",
                            ))
                            .footer(ExternalLink::new("repo-arch", "Browse source on GitHub", REPO_URL)),
                    ),
            )
    }
}
