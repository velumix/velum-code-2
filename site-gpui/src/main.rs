mod assets;
mod data;
mod preview_ide;
mod release;
mod sections;
mod theme;

#[cfg(target_family = "wasm")]
use std::rc::Rc;

use ely_agent::ChangeState;
use ely_core::{
    Assets as ElyAssets,
    buttons::{Button, IconButton, SegmentedControl},
    data_display::{Badge, Tone},
    forms::{InputEvent, TextInput},
    layout::ScrollArea,
    primitives::{FocusScope, Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::{Caption, ExternalLink, Kbd, Overline},
};
use gpui::{
    App, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, ScrollHandle, Subscription,
    TaskExt as _, Window, WindowOptions, div, prelude::*, px, rems,
};

use crate::{
    data::{DEMO_CHATS, EditorFileTab, NavSection, PreviewView, ShortcutCategory},
    release::{LICENSE_URL, RELEASES_ALL_URL, REPO_URL, ReleaseInfo, SECURITY_URL},
    theme::{ThemeId, apply_theme, load_saved_theme, save_theme},
};

pub(crate) struct VelumSite {
    focus: FocusHandle,
    theme_id: ThemeId,
    section: NavSection,
    sidebar_open: bool,
    scroll: ScrollHandle,
    release: ReleaseInfo,
    preview_view: PreviewView,
    preview_chat_ix: usize,
    preview_editor_tab: EditorFileTab,
    preview_diff_states: Vec<ChangeState>,
    shortcut_cat: ShortcutCategory,
    shortcut_input: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

impl VelumSite {
    fn new(initial_theme: ThemeId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let shortcut_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Filter shortcuts (e.g. new chat, git, lsp, split)…")
        });
        let input_sub = cx.subscribe(&shortcut_input, |_this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Changed) {
                cx.notify();
            }
        });

        // Fetch live latest release metadata asynchronously in the browser.
        cx.spawn(async move |this, cx| {
            if let Some(live) = release::fetch_latest_release().await {
                let _ = this.update(cx, |site, cx| {
                    site.release = live;
                    cx.notify();
                });
            }
        })
        .detach();

        Self {
            focus,
            theme_id: initial_theme,
            section: NavSection::Overview,
            sidebar_open: true,
            scroll: ScrollHandle::new(),
            release: ReleaseInfo::fallback(),
            preview_view: PreviewView::Chat,
            preview_chat_ix: 0,
            preview_editor_tab: EditorFileTab::WatcherRs,
            preview_diff_states: vec![ChangeState::Proposed; DEMO_CHATS.len()],
            shortcut_cat: ShortcutCategory::All,
            shortcut_input,
            _subs: vec![input_sub],
        }
    }

    pub(crate) fn select_section(&mut self, next: NavSection, cx: &mut Context<Self>) {
        self.section = next;
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    fn set_theme(&mut self, next: ThemeId, cx: &mut Context<Self>) {
        self.theme_id = next;
        apply_theme(next, cx);
        save_theme(next);
        cx.notify();
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Don't hijack typing when the Shortcuts SearchInput has focus.
        if self.shortcut_input.read(cx).focus().is_focused(window) {
            if event.keystroke.key == "escape" {
                self.shortcut_input.update(cx, |inp, cx| inp.set_text("", cx));
                window.focus(&self.focus, cx);
                cx.notify();
            }
            return;
        }
        if event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
            || event.keystroke.modifiers.platform
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "1" => self.select_section(NavSection::Overview, cx),
            "2" => self.select_section(NavSection::ChatAndAgents, cx),
            "3" => self.select_section(NavSection::IdeAndToolchains, cx),
            "4" => self.select_section(NavSection::WebGpuAndMobile, cx),
            "5" => self.select_section(NavSection::PerformanceAndSecurity, cx),
            "6" => self.select_section(NavSection::Shortcuts, cx),
            "7" => self.select_section(NavSection::InstallAndArch, cx),
            "t" => self.set_theme(self.theme_id.next(), cx),
            "[" => {
                self.sidebar_open = !self.sidebar_open;
                cx.notify();
            }
            "/" => {
                self.select_section(NavSection::Shortcuts, cx);
                let focus = self.shortcut_input.read(cx).focus().clone();
                window.focus(&focus, cx);
            }
            _ => {}
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let site = cx.entity().downgrade();
        let dl_url = self.release.download_url.clone();

        let mut theme_seg = SegmentedControl::new("theme-switcher", self.theme_id.id())
            .size(ControlSize::Sm)
            .on_change(move |val, _, cx| {
                if let Some(next) = ThemeId::from_id(val.as_ref()) {
                    let _ = site.update(cx, |this, cx| this.set_theme(next, cx));
                }
            });
        for tid in ThemeId::ALL {
            theme_seg = theme_seg.segment(tid.id(), tid.label(), None);
        }

        div()
            .w_full()
            .h(rems(3.5))
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .bg(colors.surface)
            .border_b_1()
            .border_color(colors.border)
            // Left: Sidebar toggle + Brand Mark + Version Pill
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        IconButton::new("toggle-nav-sidebar", IconName::PanelLeft)
                            .size(ControlSize::Sm)
                            .tooltip("Toggle navigation sidebar ([)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_open = !this.sidebar_open;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("brand-home")
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_1p5()
                            .py_1()
                            .rounded(theme.radius(Radius::Md))
                            .hover(|s| s.bg(colors.hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_section(NavSection::Overview, cx);
                            }))
                            .child(gpui::img("assets/velum.svg").size_6().flex_none())
                            .child(
                                div()
                                    .text_size(theme.text_size(TextSize::Md))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(colors.fg)
                                    .child("VelumCode 2.0"),
                            ),
                    )
                    .child(
                        Badge::new(format!("GPUI · {}", self.release.tag))
                            .tone(Tone::Accent),
                    ),
            )
            // Right: Live 5-Theme Switcher + GitHub Link + Primary Download CTA
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(theme_seg)
                    .child(ExternalLink::new("top-github", "GitHub", REPO_URL))
                    .child(
                        Button::new("top-download", "Download")
                            .primary()
                            .size(ControlSize::Sm)
                            .icon(IconName::Download)
                            .on_click(move |_, _, cx| cx.open_url(&dl_url)),
                    ),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let mut last_group = "";
        let mut nav_items = Vec::new();

        for (ix, sec) in NavSection::ALL.iter().copied().enumerate() {
            let grp = sec.group();
            if grp != last_group {
                last_group = grp;
                nav_items.push(
                    div()
                        .pt_3()
                        .pb_1()
                        .px_2p5()
                        .child(Overline::new(grp))
                        .into_any_element(),
                );
            }
            let selected = self.section == sec;
            nav_items.push(
                div()
                    .id(("nav-sec", ix))
                    .w_full()
                    .px_2p5()
                    .py_2()
                    .rounded(theme.radius(Radius::Md))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    // Per GPUI Kit Design Guides: surface fill + weight for selection, NO left-edge bar
                    .when(selected, |el| el.bg(colors.active))
                    .when(!selected, |el| el.hover(|s| s.bg(colors.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_section(sec, cx);
                    }))
                    .child(
                        Icon::new(sec.icon())
                            .size(IconSize::Sm)
                            .color(if selected {
                                colors.accent
                            } else {
                                colors.fg_muted
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme.text_size(TextSize::Sm))
                            .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .text_color(if selected {
                                colors.fg
                            } else {
                                colors.fg_muted
                            })
                            .child(sec.label()),
                    )
                    .child(
                        div()
                            .font_family(theme.mono_family.clone())
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(colors.fg_subtle)
                            .child(sec.key_hint()),
                    )
                    .into_any_element(),
            );
        }

        div()
            .w(rems(15.))
            .flex_none()
            .h_full()
            .px_2p5()
            .pb_3()
            .flex()
            .flex_col()
            .justify_between()
            .bg(colors.sunken)
            .border_r_1()
            .border_color(colors.border)
            .child(div().flex().flex_col().gap_0p5().children(nav_items))
            // Bottom live renderer badge
            .child(
                div()
                    .p_3()
                    .rounded(theme.radius(Radius::Lg))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.surface)
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_size(theme.text_size(TextSize::Xs))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.fg)
                            .child(div().size_2().rounded_full().bg(colors.success))
                            .child("Running in GPUI Web"),
                    )
                    .child(Caption::new("GPUI 0.3.16 + Ely Components on WebGPU / WebGL2"))
                    .child(
                        div()
                            .pt_1()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(Caption::new("Cycle theme"))
                            .child(Kbd::new("t")),
                    ),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();

        div()
            .w_full()
            .h_8()
            .flex_none()
            .px_4()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .bg(colors.surface)
            .border_t_1()
            .border_color(colors.border)
            .text_size(theme.text_size(TextSize::Xs))
            .text_color(colors.fg_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child("VelumCode 2.0 · Apache-2.0")
                    .child("·")
                    .child(format!("Theme: {}", self.theme_id.full_label())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(ExternalLink::new("ft-repo", "Repository", REPO_URL))
                    .child(ExternalLink::new("ft-rel", "Releases", RELEASES_ALL_URL))
                    .child(ExternalLink::new("ft-lic", "License", LICENSE_URL))
                    .child(ExternalLink::new("ft-sec", "Security", SECURITY_URL)),
            )
    }
}

impl Render for VelumSite {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();

        let content = match self.section {
            NavSection::Overview => self.render_overview(window, cx).into_any_element(),
            NavSection::ChatAndAgents => self.render_chat_and_agents(cx).into_any_element(),
            NavSection::IdeAndToolchains => self.render_ide_and_toolchains(cx).into_any_element(),
            NavSection::WebGpuAndMobile => self.render_webgpu_and_mobile(cx).into_any_element(),
            NavSection::PerformanceAndSecurity => {
                self.render_performance_and_security(cx).into_any_element()
            }
            NavSection::Shortcuts => self.render_shortcuts(cx).into_any_element(),
            NavSection::InstallAndArch => self.render_install_and_arch(cx).into_any_element(),
        };

        FocusScope::new(&self.focus)
            .root()
            .size_full()
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(colors.bg)
                    .text_color(colors.fg)
                    .on_key_down(cx.listener(Self::handle_key_down))
                    .child(self.render_header(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .when(self.sidebar_open, |row| row.child(self.render_sidebar(cx)))
                            .child(
                                ScrollArea::new("main-scroll-region")
                                    .vertical()
                                    .shadows()
                                    .track_scroll(&self.scroll)
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .child(
                                        div()
                                            .w_full()
                                            .px_8()
                                            .py_6()
                                            .child(
                                                div()
                                                    .w_full()
                                                    .max_w(px(1100.))
                                                    .mx_auto()
                                                    .pb_12()
                                                    .child(content),
                                            ),
                                    ),
                            ),
                    )
                    .child(self.render_footer(cx)),
            )
    }
}

#[cfg(target_family = "wasm")]
fn dismiss_boot_splash() {
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        if let Some(el) = doc.get_element_by_id("gpui-boot") {
            let _ = el.class_list().add_1("hidden");
        }
    }
}

fn main() {
    #[cfg(target_family = "wasm")]
    gpui_platform::web_init();

    #[cfg(target_family = "wasm")]
    let app = {
        let platform = Rc::new(gpui_web::WebPlatform::new_with_backend_and_font_fallback(
            false,
            gpui_web::WebBackendPreference::Auto,
            gpui_web::CanvasFontFallback::EmojiAndCjk,
        ));
        let http = std::sync::Arc::new(platform.fetch_http_client());
        gpui::Application::with_platform(platform).with_http_client(http)
    };
    #[cfg(not(target_family = "wasm"))]
    let app = gpui_platform::application();

    app.with_assets(ElyAssets::before(assets::SiteAssets))
        .run(|cx: &mut App| {
            ely_core::init(cx).expect("Ely GPUI core failed to initialize");
            let initial_theme = load_saved_theme();
            apply_theme(initial_theme, cx);

            cx.open_window(WindowOptions::default(), move |window, cx| {
                #[cfg(target_family = "wasm")]
                dismiss_boot_splash();
                cx.new(|cx| VelumSite::new(initial_theme, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
