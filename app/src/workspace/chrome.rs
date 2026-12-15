//! Main window chrome: TitleBar, Left Sidebar (Files/Search/Threads + nav),
//! conversation history list, and Status Bar.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::hud::HudMaterial;
use crate::palette as c;
use crate::panels::bot_color;
use crate::sample::Entry;
use crate::tray;
use crate::ui::UiStyled as _;
use crate::updater;
use crate::workspace::agent_ui::{phase_color, phase_indicator};
use crate::workspace::bots::bot_initials;
use crate::workspace::{
    activity_item, chip, chip_button, dot, icon_button, pulse_dot, relative_time, spinner,
    ACTIVITY_BAR_WIDTH,
};
use crate::{Backend, ChatsFilter, SidebarMode, ViewKind, Workspace, MONO};

impl Workspace {
    pub(crate) fn title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title: SharedString = if self.view == ViewKind::Colab {
            "Google Colab".into()
        } else if self.view == ViewKind::Forge {
            "Velum Forge".into()
        } else if self.view == ViewKind::Gojo {
            "Gojo Studio".into()
        } else if self.view == ViewKind::Beads {
            "Velum Beads".into()
        } else if self.view == ViewKind::GitHub {
            "GitHub Hub".into()
        } else if self.view == ViewKind::Automations {
            "Automations".into()
        } else if self.view == ViewKind::Team {
            "Team Room".into()
        } else if self.view == ViewKind::Notebook {
            let nb = self.notebook.read(cx);
            let name = nb
                .current_path()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("Notebook");
            if nb.is_dirty() {
                format!("{name} •").into()
            } else {
                name.to_owned().into()
            }
        } else if self.view == ViewKind::Editor {
            if let Some(status) = self.active_editor().read(cx).active_status(cx) {
                let name = status
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Untitled");
                if status.dirty {
                    format!("{name} •").into()
                } else {
                    name.to_owned().into()
                }
            } else {
                self.threads
                    .get(self.active)
                    .map(|thread| thread.title.clone())
                    .unwrap_or_else(|| "Velum Code".into())
            }
        } else {
            self.threads
                .get(self.active)
                .map(|thread| thread.title.clone())
                .unwrap_or_else(|| "Velum Code".into())
        };
        let project = self
            .workspace_path()
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_owned();
        let errors = self.notifications.iter().filter(|note| note.error).count();
        let maximized = window.is_maximized();
        let show_win_controls = !cfg!(target_os = "macos") && !cfg!(target_family = "wasm");

        let drag_bar = h_flex()
            .id("title-bar-inner")
            .flex_1()
            .min_w_0()
            .h_full()
            .pl(if cfg!(target_os = "macos") {
                px(80.)
            } else {
                px(12.)
            })
            .pr_1()
            .gap_1()
            .items_center()
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .text_label()
                    .child(
                        chip(
                            "velum-mark",
                            IconName::Bot,
                            "Velum Code".into(),
                            c::accent(),
                        )
                        .cursor_pointer()
                        .on_click(
                            cx.listener(|this, _, _, cx| this.show_view(ViewKind::Editor, cx)),
                        ),
                    )
                    .child(div().text_color(c::text_subtle()).child("/"))
                    .child(
                        chip_button("project", project)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_workspace_menu(cx))),
                    )
                    .child(
                        icon_button(
                            "open-folder-os",
                            IconName::ExternalLink,
                            "Reveal project folder in Explorer",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_workspace_folder(cx))),
                    )
                    .when(!self.branch.is_empty(), |d| {
                        d.child(
                            chip(
                                "branch",
                                IconName::Github,
                                self.branch.clone(),
                                c::text_muted(),
                            )
                            .cursor_pointer()
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.gojo_menu_open = false;
                                    this.toggle_branch_menu(window, cx);
                                },
                            )),
                        )
                    })
                    .child(
                        chip(
                            "dashboard-chip",
                            IconName::LayoutDashboard,
                            "Dashboard".into(),
                            c::accent(),
                        )
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.gojo_menu_open = false;
                            this.forge_menu_open = false;
                            this.branch_menu_open = false;
                            this.palette_open = false;
                            this.quick_open_open = false;
                            this.symbol_picker_open = false;
                            this.open_view(ViewKind::Dashboard, cx);
                        })),
                    )
                    .child(
                        chip(
                            "gojo-chip",
                            IconName::RefreshCw,
                            if self.gojo_busy {
                                "Gojo…".into()
                            } else {
                                "Gojo".into()
                            },
                            c::accent(),
                        )
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.gojo_menu_open = false;
                            this.forge_menu_open = false;
                            this.branch_menu_open = false;
                            this.palette_open = false;
                            this.quick_open_open = false;
                            this.symbol_picker_open = false;
                            this.open_view(ViewKind::Gojo, cx);
                        })),
                    )
                    .child(
                        chip(
                            "forge-chip",
                            IconName::LayoutDashboard,
                            if self.forge_busy {
                                "Forge…".into()
                            } else {
                                "Forge".into()
                            },
                            c::purple(),
                        )
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.forge_menu_open = false;
                            this.gojo_menu_open = false;
                            this.branch_menu_open = false;
                            this.palette_open = false;
                            this.quick_open_open = false;
                            this.symbol_picker_open = false;
                            this.open_view(ViewKind::Forge, cx);
                        })),
                    )
                    .child(
                        chip(
                            "beads-chip",
                            IconName::CircleCheck,
                            "Beads".into(),
                            c::green(),
                        )
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.forge_menu_open = false;
                            this.gojo_menu_open = false;
                            this.branch_menu_open = false;
                            this.palette_open = false;
                            this.quick_open_open = false;
                            this.symbol_picker_open = false;
                            this.open_view(ViewKind::Beads, cx);
                        })),
                    )
                    .when_some(
                        match &self.update_state {
                            updater::UpdateState::Available(info) => {
                                Some((format!("Update v{}", info.version), c::green()))
                            }
                            updater::UpdateState::Downloading { version } => {
                                Some((format!("Downloading v{version}…"), c::accent()))
                            }
                            updater::UpdateState::Installing { version } => {
                                Some((format!("Installing v{version}…"), c::accent()))
                            }
                            _ => None,
                        },
                        |d, (label, color)| {
                            d.child(
                                chip("update-chip", IconName::ArrowDown, label, color)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_view(ViewKind::Settings, cx);
                                    })),
                            )
                        },
                    ),
            )
            // Dedicated OS drag & double-click-to-maximize region between left chips and right tools.
            .child(
                h_flex()
                    .id("title-bar-drag")
                    .flex_1()
                    .min_w(px(24.))
                    .h_full()
                    .pl_2()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .max_w(px(260.))
                            .truncate()
                            .text_label()
                            .text_color(c::text_subtle())
                            .child(title),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .pr_1()
                    .items_center()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .child(
                        icon_button(
                            "quick-open-btn",
                            IconName::FileText,
                            "Quick Open File (Ctrl+P)",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_quick_file(window, cx);
                        })),
                    )
                    .child(
                        icon_button("search", IconName::Search, "Command palette (Ctrl+Shift+P)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let opening = !this.palette_open;
                                this.close_all_overlays(window, cx);
                                this.palette_open = opening;
                                this.modal_selected_index = 0;
                                if this.palette_open {
                                    this.palette_query.update(cx, |s, cx| s.focus(window, cx));
                                }
                                cx.notify();
                            })),
                    )
                    .child(group_divider())
                    .child(
                        div()
                            .radius_control()
                            .when(self.editor_split_open, |d| d.bg(c::element_selected()))
                            .child(
                                icon_button(
                                    "toggle-split-editor-btn",
                                    IconName::Frame,
                                    "Toggle Split Editor Pane (Ctrl+\\)",
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.toggle_split_editor(window, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .radius_control()
                            .when(self.preview_open, |d| d.bg(c::element_selected()))
                            .child(
                                icon_button(
                                    "toggle-preview-btn",
                                    IconName::Globe,
                                    "Toggle Split Preview — Web / Image / Markdown (Ctrl+Shift+V)",
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.toggle_preview(window, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .radius_control()
                            .when(self.agent_dock_open, |d| d.bg(c::element_selected()))
                            .child(
                                icon_button(
                                    "toggle-agent-dock",
                                    IconName::PanelRight,
                                    "Toggle Agent Panel (Ctrl+Shift+A)",
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_agent_dock(cx))),
                            ),
                    )
                    .child(group_divider())
                    .child(
                        div()
                            .relative()
                            .child(
                                icon_button(
                                    "bell",
                                    IconName::Bell,
                                    if errors > 0 {
                                        "Notifications — errors waiting"
                                    } else {
                                        "Notifications"
                                    },
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        let opening = !this.notifications_open;
                                        this.close_all_overlays(window, cx);
                                        this.notifications_open = opening;
                                        cx.notify();
                                    },
                                )),
                            )
                            .when(errors > 0 || !self.notifications.is_empty(), |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top(px(2.))
                                        .right(px(2.))
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(if errors > 0 { c::red() } else { c::accent() }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("avatar")
                            .size(px(22.))
                            .rounded_full()
                            .bg(c::purple())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_meta()
                            .font_semibold()
                            .text_color(c::bg())
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.open_view(ViewKind::Settings, cx)
                                }),
                            )
                            .child("C"),
                    ),
            );

        let win_btn = |id: &'static str, icon: IconName, danger: bool| {
            let fg = c::title_bar_fg();
            let hover_bg = if danger { c::red() } else { c::element_hover() };
            let hover_fg = if danger { gpui::white() } else { c::text() };
            let active_bg = if danger {
                c::red().opacity(0.85)
            } else {
                c::element_selected()
            };
            div()
                .id(id)
                .w(px(44.))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(fg)
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                .active(move |s| s.bg(active_bg).text_color(hover_fg))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .child(Icon::new(icon).small())
        };

        h_flex()
            .id("velum-title-bar")
            .h(px(34.))
            .w_full()
            .flex_none()
            .items_center()
            .bg(HudMaterial::chrome_bar(
                c::title_bar(),
                c::accent(),
                false,
                0.24,
            ))
            .text_color(c::title_bar_fg())
            .border_b_1()
            .border_color(c::border())
            .child(drag_bar)
            .when(show_win_controls, |bar| {
                bar.child(
                    h_flex()
                        .h_full()
                        .flex_none()
                        .items_center()
                        .child(
                            win_btn("win-minimize", IconName::WindowMinimize, false).on_click(
                                |_, window, cx| {
                                    cx.stop_propagation();
                                    tray::minimize_window(window);
                                },
                            ),
                        )
                        .child(
                            win_btn(
                                "win-maximize",
                                if maximized {
                                    IconName::WindowRestore
                                } else {
                                    IconName::WindowMaximize
                                },
                                false,
                            )
                            .on_click(|_, window, cx| {
                                cx.stop_propagation();
                                tray::toggle_maximize_window(window);
                            }),
                        )
                        .child(win_btn("win-close", IconName::WindowClose, true).on_click(
                            |_, window, cx| {
                                cx.stop_propagation();
                                tray::close_window(window);
                            },
                        )),
                )
            })
    }

    /// VS Code-style activity bar: the far-left icon column. The first three
    /// items switch the sidebar (clicking the active one collapses it, and
    /// clicking one while in a studio panel returns to the editor with that
    /// sidebar); the rest open their view in the main area and automatically
    /// tuck the left sidebar away (clicking again returns to the editor).
    pub(crate) fn activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.sidebar_mode;
        let sidebar_on =
            |m: SidebarMode| !self.view.is_studio_panel() && self.sidebar_open && mode == m;
        v_flex()
            .w(ACTIVITY_BAR_WIDTH)
            .h_full()
            .flex_none()
            .py_1()
            .bg(c::activity_bar())
            .border_r_1()
            .border_color(c::border())
            .child(
                activity_item(
                    "activity-explorer",
                    IconName::Folder,
                    "Explorer (Ctrl+B)",
                    sidebar_on(SidebarMode::Files),
                    None,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.view.is_studio_panel() {
                        // Explorer means "files and the editor".
                        this.show_view(ViewKind::Editor, cx);
                        this.sidebar_open = true;
                        this.sidebar_mode = SidebarMode::Files;
                    } else {
                        this.toggle_sidebar_mode(SidebarMode::Files);
                    }
                    this.save_shell_preferences();
                    cx.notify();
                })),
            )
            .child(
                activity_item(
                    "activity-search",
                    IconName::Search,
                    "Search (Ctrl+Shift+F)",
                    sidebar_on(SidebarMode::Search),
                    None,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if !this.view.is_studio_panel()
                        && this.sidebar_open
                        && this.sidebar_mode == SidebarMode::Search
                    {
                        this.sidebar_open = false;
                        this.save_shell_preferences();
                        cx.notify();
                    } else {
                        this.open_workspace_search(window, cx);
                    }
                })),
            )
            .child(
                activity_item(
                    "activity-threads",
                    IconName::Inbox,
                    "Chats",
                    sidebar_on(SidebarMode::Threads)
                        || (self.view == ViewKind::Chat && !self.sidebar_open),
                    self.running_threads_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.view.is_studio_panel() {
                        this.show_view(ViewKind::Chat, cx);
                        this.sidebar_open = true;
                        this.sidebar_mode = SidebarMode::Threads;
                    } else if this.sidebar_open && this.sidebar_mode == SidebarMode::Threads {
                        this.sidebar_open = false;
                    } else {
                        this.sidebar_open = true;
                        this.sidebar_mode = SidebarMode::Threads;
                        if this.view != ViewKind::Chat {
                            this.agent_dock_open = true;
                        }
                    }
                    this.save_shell_preferences();
                    cx.notify();
                })),
            )
            .child(div().mx_2p5().my_1().h(px(1.)).bg(c::border()))
            .child(
                activity_item(
                    "activity-colab",
                    IconName::Cpu,
                    "Google Colab",
                    self.view == ViewKind::Colab,
                    self.colab_badge(cx),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Colab, cx))),
            )
            .child(
                activity_item(
                    "activity-forge",
                    IconName::Inspector,
                    "Velum Forge (Live 3D Studio)",
                    self.view == ViewKind::Forge,
                    self.forge_badge(cx),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Forge, cx))),
            )
            .child(
                activity_item(
                    "activity-gojo",
                    IconName::Frame,
                    "Gojo (Live Roblox Studio)",
                    self.view == ViewKind::Gojo,
                    self.gojo_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Gojo, cx))),
            )
            .child(
                activity_item(
                    "activity-beads",
                    IconName::CircleCheck,
                    "Velum Beads (Rust Gas Town)",
                    self.view == ViewKind::Beads,
                    self.beads_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Beads, cx))),
            )
            .child(
                activity_item(
                    "activity-github",
                    IconName::Github,
                    "GitHub Hub",
                    self.view == ViewKind::GitHub,
                    None,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::GitHub, cx))),
            )
            .child(
                activity_item(
                    "activity-git",
                    IconName::Replace,
                    "Source Control (Ctrl+Shift+G)",
                    self.view == ViewKind::Diff,
                    None,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Diff, cx))),
            )
            .child(
                activity_item(
                    "activity-kanban",
                    IconName::LayoutDashboard,
                    "Kanban Board",
                    self.view == ViewKind::Kanban,
                    self.board_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Kanban, cx))),
            )
            .child(
                activity_item(
                    "activity-automations",
                    IconName::Settings2,
                    "Routines & Automations",
                    self.view == ViewKind::Automations,
                    self.automations_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Automations, cx))),
            )
            .child(
                activity_item(
                    "activity-bots",
                    IconName::Bot,
                    "Bots",
                    self.view == ViewKind::Bots,
                    self.bots_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Bots, cx))),
            )
            .child(
                activity_item(
                    "activity-team",
                    IconName::User,
                    "Team Room",
                    self.view == ViewKind::Team,
                    self.team_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Team, cx))),
            )
            .child(
                activity_item(
                    "activity-memory",
                    IconName::BookOpen,
                    "Memory",
                    self.view == ViewKind::Memory,
                    self.memory_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Memory, cx))),
            )
            .child(
                activity_item(
                    "activity-extensions",
                    IconName::Globe,
                    "Velum Market & Extensions (Ctrl+Shift+X)",
                    self.view == ViewKind::Extensions,
                    self.extensions_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Extensions, cx))),
            )
            .child(div().flex_1())
            .child(
                activity_item(
                    "activity-settings",
                    IconName::Settings,
                    "Settings (Ctrl+,)",
                    self.view == ViewKind::Settings,
                    None,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Settings, cx))),
            )
    }

    /// Opens the sidebar on `mode`, or collapses it if it already shows it.
    fn toggle_sidebar_mode(&mut self, mode: SidebarMode) {
        if self.sidebar_open && self.sidebar_mode == mode {
            self.sidebar_open = false;
        } else {
            self.sidebar_open = true;
            self.sidebar_mode = mode;
        }
    }

    /// Toggles the left sidebar. When invoked while a studio panel is open
    /// (where the left sidebar is auto-hidden), returns to the editor and
    /// reveals the sidebar immediately.
    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.view.is_studio_panel() {
            self.show_view(ViewKind::Editor, cx);
            self.sidebar_open = true;
        } else {
            self.sidebar_open = !self.sidebar_open;
        }
        self.save_shell_preferences();
        cx.notify();
    }

    fn running_threads_badge(&self) -> Option<String> {
        let running = self.threads.iter().filter(|t| t.running).count();
        (running > 0).then(|| running.to_string())
    }

    pub(crate) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.sidebar_mode;
        if mode == SidebarMode::Threads {
            return self.chats_sidebar(cx).into_any_element();
        }
        let title = match mode {
            SidebarMode::Files => "EXPLORER",
            SidebarMode::Search => "SEARCH",
            SidebarMode::Threads => "CHATS",
        };
        v_flex()
            .size_full()
            .bg(c::panel())
            .text_color(c::panel_fg())
            .child(
                h_flex()
                    .row_tall()
                    .pl_3()
                    .pr_1p5()
                    .gap_1()
                    .flex_none()
                    .child(
                        div()
                            .flex_1()
                            .text_caption()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child(title),
                    ),
            )
            .child(match mode {
                SidebarMode::Files => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.explorer.clone())
                    .into_any_element(),
                SidebarMode::Search => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.search_panel.clone())
                    .into_any_element(),
                SidebarMode::Threads => div().into_any_element(),
            })
            .into_any_element()
    }

    /// Hermes-inspired Chats sidebar: bold Chats header + Filter/Search actions,
    /// full-width New chat button with Ctrl+N keycaps, collapsible Workspace/Device
    /// container with highlighted active Agent hero card, nested working/idle chat
    /// rows, and calm Today / Yesterday / Earlier history below.
    fn chats_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread_filter = self
            .thread_search
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let search_visible = self.chats_search_open || !thread_filter.is_empty();
        let filter_mode = self.chats_filter;
        let active_ws = self.workspace_path();
        let ws_folder = active_ws
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("This device")
            .to_owned();

        let (conn_dot_color, conn_label, conn_pulsing) = match &self.backend {
            Backend::Ready { .. } => (c::green(), "Connected", false),
            Backend::Starting => (c::accent(), "Starting…", true),
            Backend::Failed(_) => (c::red(), "Offline", false),
        };

        // Determine active agent identity (Bot profile or active Provider).
        let active_thread = self.threads.get(self.active);
        let (agent_name, agent_accent, agent_initials): (String, Hsla, Option<String>) =
            if let Some(t) = active_thread.filter(|t| t.bot_id.is_some() && !t.bot.is_empty()) {
                let col = t
                    .bot_id
                    .as_deref()
                    .and_then(|id| {
                        self.bots_view
                            .as_ref()?
                            .profiles
                            .iter()
                            .find(|p| p.id == id)
                            .map(|p| bot_color(&p.color))
                    })
                    .unwrap_or_else(c::accent);
                (t.bot.to_string(), col, Some(bot_initials(t.bot.as_ref())))
            } else {
                let provider_name = self.active_provider().label();
                (format!("Velum · {provider_name}"), c::accent(), None)
            };

        let mut distinct_agents: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for t in &self.threads {
            let key = t
                .bot_id
                .clone()
                .unwrap_or_else(|| t.provider.label().to_owned());
            distinct_agents.insert(key);
        }
        let agent_count = distinct_agents.len().max(1);
        let total_open = self.threads.len();
        let running_count = self.threads.iter().filter(|t| t.running).count();
        let agent_sub = if running_count > 0 {
            format!(
                "{total_open} {} · {running_count} working",
                if total_open == 1 { "chat" } else { "chats" }
            )
        } else {
            format!(
                "{total_open} {}",
                if total_open == 1 { "chat" } else { "chats" }
            )
        };

        let active_rows: Vec<AnyElement> = self
            .threads
            .iter()
            .enumerate()
            .filter_map(|(ix, t)| {
                if filter_mode == ChatsFilter::Working && !t.running {
                    return None;
                }
                if filter_mode == ChatsFilter::Workspace
                    && !t.workspace.is_empty()
                    && !t.workspace.eq_ignore_ascii_case(&active_ws)
                {
                    return None;
                }
                if !thread_filter.is_empty()
                    && !t.title.to_ascii_lowercase().contains(&thread_filter)
                    && !t.bot.to_ascii_lowercase().contains(&thread_filter)
                    && !t
                        .provider
                        .label()
                        .to_ascii_lowercase()
                        .contains(&thread_filter)
                {
                    return None;
                }
                let active = ix == self.active;
                let show_close = self.threads.len() > 1;
                let row_group = SharedString::from(format!("sb-chat-{ix}"));
                let bot_dot_color = t.bot_id.as_deref().and_then(|id| {
                    self.bots_view
                        .as_ref()?
                        .profiles
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| bot_color(&p.color))
                });
                let live_status = if t.running {
                    let phase_lbl = match t.monitor.phase {
                        crate::status_monitor::ModelPhase::Thinking => "Thinking",
                        crate::status_monitor::ModelPhase::RunningTools => "Working",
                        crate::status_monitor::ModelPhase::WaitingApproval => "Approval",
                        crate::status_monitor::ModelPhase::WaitingQuestion => "Question",
                        crate::status_monitor::ModelPhase::Retrying => "Retrying",
                        _ => "Working",
                    };
                    Some((phase_lbl, phase_color(t.monitor.phase)))
                } else {
                    None
                };
                Some(
                    h_flex()
                        .id(("thread", ix))
                        .group(row_group.clone())
                        .px_2p5()
                        .py(if active { px(7.) } else { px(6.) })
                        .gap_2()
                        .items_center()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if active {
                            c::accent().opacity(0.45)
                        } else {
                            gpui::transparent_black()
                        })
                        .cursor_pointer()
                        .when(active, |d| d.bg(c::element_selected()))
                        .when(!active, |d| d.hover(|s| s.bg(c::element_hover())))
                        .on_click(cx.listener(move |this, _, _, cx| this.select(ix, cx)))
                        .when(t.running, |row| {
                            row.child(spinner(("thread-spin", ix), phase_color(t.monitor.phase)))
                        })
                        .when(!t.running, |row| {
                            row.when_some(bot_dot_color, |r, col| r.child(dot(col)))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_label()
                                .when(active, |d| d.font_semibold())
                                .text_color(if active { c::text() } else { c::text_muted() })
                                .child(t.title.clone()),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .items_center()
                                .child(if let Some((lbl, col)) = live_status {
                                    div()
                                        .text_caption()
                                        .font_medium()
                                        .text_color(col)
                                        .child(lbl)
                                        .into_any_element()
                                } else {
                                    div()
                                        .text_caption()
                                        .text_color(c::text_subtle())
                                        .child(t.when.clone())
                                        .into_any_element()
                                })
                                .when(show_close, |r| {
                                    r.child(
                                        div()
                                            .id(("thread-close", ix))
                                            .p_0p5()
                                            .rounded(px(5.))
                                            .opacity(0.)
                                            .group_hover(row_group, |s| s.opacity(1.))
                                            .text_color(c::text_subtle())
                                            .hover(|s| s.bg(c::element()).text_color(c::text()))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.close_thread_at(ix, cx);
                                            }))
                                            .child(Icon::new(IconName::Close).xsmall()),
                                    )
                                }),
                        )
                        .into_any_element(),
                )
            })
            .collect();

        let history_rows = self.history_section(&thread_filter, filter_mode, &active_ws, cx);
        let empty_search = (!thread_filter.is_empty() || filter_mode != ChatsFilter::All)
            && active_rows.is_empty()
            && history_rows.is_empty();

        let keycap = |label: &'static str| {
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(px(4.))
                .bg(c::element())
                .border_1()
                .border_color(c::border())
                .font_family(MONO)
                .text_size(px(10.))
                .font_medium()
                .text_color(c::text_subtle())
                .child(label)
        };

        let header_icon_btn =
            |id: &'static str, icon: IconName, active: bool, tip: &'static str| {
                div()
                    .id(id)
                    .w(px(26.))
                    .h(px(26.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if active {
                        c::accent().opacity(0.6)
                    } else {
                        c::border()
                    })
                    .bg(if active {
                        c::element_selected()
                    } else {
                        c::surface()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(if active { c::accent() } else { c::text_muted() })
                    .hover(|s| {
                        s.bg(c::element_hover())
                            .border_color(c::border_strong())
                            .text_color(c::text())
                    })
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                    })
                    .child(Icon::new(icon).xsmall())
            };

        let filter_tip = match filter_mode {
            ChatsFilter::All => "Filter chats (All — click for Working)",
            ChatsFilter::Working => "Filter chats (Working — click for This workspace)",
            ChatsFilter::Workspace => "Filter chats (This workspace — click for All)",
        };

        v_flex()
            .size_full()
            .bg(c::panel())
            .text_color(c::panel_fg())
            // 1. Bold Hermes-style Chats header + Filter & Search icon buttons
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .pt_3()
                    .pb_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(rems(1.1875))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c::text())
                            .child("Chats"),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                header_icon_btn(
                                    "chats-filter-btn",
                                    IconName::Settings2,
                                    filter_mode != ChatsFilter::All,
                                    filter_tip,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.chats_filter = this.chats_filter.next();
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                header_icon_btn(
                                    "chats-search-toggle",
                                    IconName::Search,
                                    search_visible,
                                    "Search chats",
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if this.chats_search_open
                                            && this.thread_search.read(cx).value().trim().is_empty()
                                        {
                                            this.chats_search_open = false;
                                        } else {
                                            this.chats_search_open = true;
                                            this.thread_search
                                                .update(cx, |s, cx| s.focus(window, cx));
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            // 2. Full-width New chat button with CTRL N keycaps
            .child(
                div().flex_none().px_2p5().pb_2p5().child(
                    h_flex()
                        .id("sidebar-new-chat-btn")
                        .w_full()
                        .h(px(36.))
                        .px_3()
                        .gap_2()
                        .items_center()
                        .rounded(px(9.))
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border_strong())
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(c::element_hover())
                                .border_color(c::accent().opacity(0.65))
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_new_chat(window, cx);
                        }))
                        .child(Icon::new(IconName::Plus).xsmall().text_color(c::accent()))
                        .child(
                            div()
                                .flex_1()
                                .text_label()
                                .font_medium()
                                .text_color(c::text())
                                .child("New chat"),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .items_center()
                                .child(keycap("CTRL"))
                                .child(keycap("N")),
                        ),
                ),
            )
            // 3. Collapsible search bar & active filter chip
            .when(search_visible, |col| {
                col.child(
                    div().flex_none().px_2p5().pb_2().child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .px_2p5()
                            .py_0p5()
                            .items_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(if thread_filter.is_empty() {
                                c::border_strong()
                            } else {
                                c::accent()
                            })
                            .bg(c::bg())
                            .child(
                                Icon::new(IconName::Search)
                                    .xsmall()
                                    .text_color(c::text_subtle()),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Textarea::new(&self.thread_search)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            )
                            .child(
                                div()
                                    .id("thread-search-clear")
                                    .cursor_pointer()
                                    .text_color(c::text_subtle())
                                    .hover(|s| s.text_color(c::text()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.thread_search
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this.chats_search_open = false;
                                        cx.notify();
                                    }))
                                    .child(Icon::new(IconName::Close).xsmall()),
                            ),
                    ),
                )
            })
            .when(filter_mode != ChatsFilter::All, |col| {
                col.child(
                    h_flex()
                        .flex_none()
                        .px_3()
                        .pb_2()
                        .gap_1p5()
                        .items_center()
                        .child(
                            h_flex()
                                .id("chats-filter-clear")
                                .px_2()
                                .py_0p5()
                                .gap_1()
                                .items_center()
                                .rounded_full()
                                .bg(c::accent().opacity(0.14))
                                .border_1()
                                .border_color(c::accent().opacity(0.4))
                                .cursor_pointer()
                                .text_caption()
                                .font_medium()
                                .text_color(c::accent())
                                .hover(|s| s.bg(c::accent().opacity(0.22)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.chats_filter = ChatsFilter::All;
                                    cx.notify();
                                }))
                                .child(format!("Filter: {}", filter_mode.label()))
                                .child(Icon::new(IconName::Close).xsmall()),
                        ),
                )
            })
            // 4. Agents section divider & header (count badge + Bots shortcut)
            .child(
                h_flex()
                    .flex_none()
                    .mx_2p5()
                    .pt_2()
                    .pb_1p5()
                    .px_0p5()
                    .gap_2()
                    .items_center()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .font_medium()
                            .text_color(c::text_muted())
                            .child("Agents"),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py(px(1.))
                            .rounded_full()
                            .bg(c::accent().opacity(0.18))
                            .text_caption()
                            .font_semibold()
                            .text_color(c::accent())
                            .child(agent_count.to_string()),
                    )
                    .child(
                        icon_button(
                            "chats-open-bots",
                            IconName::Bot,
                            "Open Bots & Agents Studio",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_view(ViewKind::Bots, cx);
                        })),
                    ),
            )
            // 5. Scrollable Workspace/Device Card + Nested Agent Card + Chat Rows + History
            .child(
                v_flex()
                    .id("thread-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_3()
                    .gap_1p5()
                    .child(
                        v_flex()
                            .w_full()
                            .rounded(px(12.))
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::border())
                            .p_2()
                            .gap_1p5()
                            // Device / Workspace header row
                            .child(
                                h_flex()
                                    .id("chats-device-header")
                                    .px_1()
                                    .py_0p5()
                                    .gap_1p5()
                                    .items_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover().opacity(0.6)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.chats_device_collapsed = !this.chats_device_collapsed;
                                        cx.notify();
                                    }))
                                    .child(if conn_pulsing {
                                        pulse_dot("chats-conn-dot", conn_dot_color)
                                            .into_any_element()
                                    } else {
                                        dot(conn_dot_color).into_any_element()
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_label()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child(ws_folder),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_caption()
                                            .text_color(conn_dot_color)
                                            .child(conn_label),
                                    )
                                    .child(
                                        div()
                                            .id("chats-device-new")
                                            .p_0p5()
                                            .rounded(px(5.))
                                            .text_color(c::text_subtle())
                                            .hover(|s| s.bg(c::element()).text_color(c::accent()))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.start_new_chat(window, cx);
                                            }))
                                            .child(Icon::new(IconName::Plus).xsmall()),
                                    )
                                    .child(
                                        Icon::new(if self.chats_device_collapsed {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronUp
                                        })
                                        .xsmall()
                                        .text_color(c::text_subtle()),
                                    ),
                            )
                            // Active Agent Hero Card + nested chat rows
                            .when(!self.chats_device_collapsed, |card| {
                                card.child(
                                    h_flex()
                                        .id("chats-agent-hero")
                                        .w_full()
                                        .px_2p5()
                                        .py_2()
                                        .gap_2p5()
                                        .items_center()
                                        .rounded(px(9.))
                                        .bg(agent_accent.opacity(0.18))
                                        .border_1()
                                        .border_color(agent_accent.opacity(0.65))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(agent_accent.opacity(0.24)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.chats_agent_collapsed =
                                                !this.chats_agent_collapsed;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .size(px(28.))
                                                .flex_none()
                                                .rounded_full()
                                                .bg(agent_accent)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_caption()
                                                .font_semibold()
                                                .text_color(c::bg())
                                                .child(if let Some(init) = agent_initials {
                                                    init.into_any_element()
                                                } else {
                                                    Icon::new(IconName::Bot)
                                                        .small()
                                                        .text_color(c::bg())
                                                        .into_any_element()
                                                }),
                                        )
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(px(1.))
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_label()
                                                        .font_semibold()
                                                        .text_color(c::text())
                                                        .child(agent_name),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_caption()
                                                        .text_color(c::text_muted())
                                                        .child(agent_sub),
                                                ),
                                        )
                                        .child(
                                            Icon::new(if self.chats_agent_collapsed {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronUp
                                            })
                                            .xsmall()
                                            .text_color(c::text_muted()),
                                        ),
                                )
                                .when(
                                    !self.chats_agent_collapsed,
                                    |c_box| {
                                        c_box.child(
                                            v_flex().w_full().gap_0p5().children(active_rows).when(
                                                self.threads.is_empty()
                                                    && filter_mode == ChatsFilter::All
                                                    && thread_filter.is_empty(),
                                                |rows| {
                                                    rows.child(
                                                        div()
                                                            .px_2()
                                                            .py_2()
                                                            .text_caption()
                                                            .text_color(c::text_subtle())
                                                            .child("No open chats yet."),
                                                    )
                                                },
                                            ),
                                        )
                                    },
                                )
                            }),
                    )
                    .children(history_rows)
                    .when(empty_search, |list| {
                        list.child(
                            div()
                                .px_3()
                                .py_4()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child("No matching chats."),
                        )
                    }),
            )
    }

    /// Saved conversations grouped cleanly into Today / Yesterday / Earlier (Hermes-style).
    pub(crate) fn history_section(
        &self,
        filter: &str,
        mode: ChatsFilter,
        active_ws: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if mode == ChatsFilter::Working {
            return Vec::new();
        }
        let open: std::collections::HashSet<&str> = self
            .threads
            .iter()
            .filter_map(|t| t.tab.as_deref())
            .collect();
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let mut today = Vec::new();
        let mut yesterday = Vec::new();
        let mut earlier = Vec::new();

        for (ix, saved) in self
            .history
            .iter()
            .filter(|saved| !open.contains(saved.tab.as_str()))
            .filter(|saved| {
                mode != ChatsFilter::Workspace || saved.workspace.eq_ignore_ascii_case(active_ws)
            })
            .filter(|saved| {
                filter.is_empty()
                    || saved.title.to_ascii_lowercase().contains(filter)
                    || saved.workspace.to_ascii_lowercase().contains(filter)
            })
            .take(36)
            .enumerate()
        {
            let tab = saved.tab.clone();
            let forget_tab = saved.tab.clone();
            let grp = SharedString::from(format!("hist-row-{ix}"));
            let other_ws = !saved.workspace.eq_ignore_ascii_case(active_ws);
            let folder = saved
                .workspace
                .trim_end_matches(['\\', '/'])
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or_default()
                .to_owned();
            let row = h_flex()
                .id((ElementId::from("history"), tab.clone()))
                .group(grp.clone())
                .px_2p5()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(c::element_hover()))
                .on_click(cx.listener(move |this, _, _, cx| this.resume(tab.clone(), cx)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .truncate()
                                .text_label()
                                .text_color(c::text_muted())
                                .child(saved.title.clone()),
                        )
                        .when(other_ws && !folder.is_empty(), |col| {
                            col.child(
                                div()
                                    .truncate()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(folder),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .text_caption()
                                .text_color(c::text_subtle())
                                .child(relative_time(saved.modified)),
                        )
                        .child(
                            div()
                                .id((ElementId::from("history-forget"), forget_tab.clone()))
                                .p_0p5()
                                .rounded(px(5.))
                                .opacity(0.)
                                .group_hover(grp, |s| s.opacity(1.))
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element()).text_color(c::red()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.forget_history(forget_tab.clone(), cx);
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        ),
                )
                .into_any_element();

            let age = now_secs.saturating_sub(saved.modified);
            if age < 86_400 {
                today.push(row);
            } else if age < 172_800 {
                yesterday.push(row);
            } else {
                earlier.push(row);
            }
        }

        let mut section = Vec::new();
        for (label, rows) in [
            ("TODAY", today),
            ("YESTERDAY", yesterday),
            ("EARLIER", earlier),
        ] {
            if rows.is_empty() {
                continue;
            }
            section.push(
                div()
                    .pt_2()
                    .pb_0p5()
                    .px_2p5()
                    .text_caption()
                    .font_semibold()
                    .text_color(c::text_subtle())
                    .child(label)
                    .into_any_element(),
            );
            section.extend(rows);
        }
        section
    }

    pub(crate) fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor_status = self.active_editor().read(cx).active_status(cx);
        h_flex()
            .row()
            .flex_none()
            .px_2()
            .gap_3()
            .bg(HudMaterial::chrome_bar(
                c::status_bar(),
                c::accent(),
                true,
                0.16,
            ))
            .border_t_1()
            .border_color(c::border())
            .text_meta()
            .text_color(c::status_bar_fg())
            .child(
                icon_button(
                    "toggle-sidebar",
                    IconName::PanelLeft,
                    "Toggle Explorer (Ctrl+B)",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_sidebar(cx);
                })),
            )
            .child(
                icon_button(
                    "terminal",
                    IconName::SquareTerminal,
                    "Toggle terminal (Ctrl+`)",
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))),
            )
            .child({
                let thread_errors = self
                    .threads
                    .get(self.active)
                    .map(|t| {
                        t.entries
                            .iter()
                            .filter(|e| matches!(e, Entry::Notice { error: true, .. }))
                            .count()
                    })
                    .unwrap_or(0);
                let errors = thread_errors + self.lsp_errors;
                let warnings = self.lsp_warnings;
                let (icon, color, label) = if errors == 0 && warnings == 0 {
                    (
                        IconName::CircleCheck,
                        c::success(),
                        "No problems".to_string(),
                    )
                } else if errors > 0 && warnings > 0 {
                    (
                        IconName::CircleX,
                        c::error(),
                        format!(
                            "{errors} err{} · {warnings} warn{}",
                            if errors == 1 { "" } else { "s" },
                            if warnings == 1 { "" } else { "s" }
                        ),
                    )
                } else if errors > 0 {
                    (
                        IconName::CircleX,
                        c::error(),
                        format!("{errors} error{}", if errors == 1 { "" } else { "s" }),
                    )
                } else {
                    (
                        IconName::TriangleAlert,
                        c::warning(),
                        format!("{warnings} warning{}", if warnings == 1 { "" } else { "s" }),
                    )
                };
                h_flex()
                    .id("problems")
                    .gap_1()
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .child(Icon::new(icon).xsmall().text_color(c::on_status_bar(color)))
                    .child(label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_problems_panel(window, cx);
                    }))
            })
            .child(div().flex_1())
            .when_some(self.remote_active_badge(), |d, label| {
                d.child(
                    h_flex()
                        .id("status-remote-active")
                        .gap_1()
                        .px_1p5()
                        .h(px(20.))
                        .rounded_sm()
                        .bg(c::element())
                        .cursor_pointer()
                        .text_color(c::green())
                        .hover(|s| s.bg(c::element_hover()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_category = crate::SettingsCategory::RemoteAccess;
                            this.open_view(ViewKind::Settings, cx);
                        }))
                        .child(dot(c::green()))
                        .child(label),
                )
            })
            .when_some(
                self.colab_mcp.telemetry_snapshot().active_phase,
                |d, phase| {
                    d.child(
                        h_flex()
                            .id("status-colab-ephemeral-phase")
                            .gap_1()
                            .px_1p5()
                            .h(px(20.))
                            .rounded_sm()
                            .bg(c::element())
                            .cursor_pointer()
                            .text_color(c::on_status_bar(c::accent()))
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_view(ViewKind::Colab, cx);
                            }))
                            .child(pulse_dot("colab-eph-dot", c::on_status_bar(c::accent())))
                            .child(div().max_w(px(220.)).truncate().child(phase)),
                    )
                },
            )
            .when_some(self.notebook.read(cx).active_server_label(), |d, label| {
                let state = self.notebook.read(cx).kernel_state();
                let color = match state {
                    crate::jupyter::KernelState::Busy => c::accent(),
                    crate::jupyter::KernelState::Error => c::red(),
                    crate::jupyter::KernelState::Connecting => c::yellow(),
                    _ => c::green(),
                };
                d.child(
                    h_flex()
                        .id("status-colab-kernel")
                        .gap_1()
                        .px_1p5()
                        .h(px(20.))
                        .rounded_sm()
                        .bg(c::element())
                        .cursor_pointer()
                        .text_color(c::text())
                        .hover(|s| s.bg(c::element_hover()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_view(ViewKind::Colab, cx);
                        }))
                        .child(dot(color))
                        .child(div().max_w(px(180.)).truncate().child(label)),
                )
            })
            .when_some(self.ext_progress.clone(), |d, label| {
                d.child(
                    h_flex()
                        .gap_1()
                        .text_color(c::on_status_bar(c::accent()))
                        .child(pulse_dot("ext-progress-dot", c::on_status_bar(c::accent())))
                        .child(label),
                )
            })
            .children(self.ext_status_items.iter().enumerate().map(|(ix, item)| {
                let cmd = item.command.clone();
                let tip = if item.tooltip.is_empty() {
                    item.text.clone()
                } else {
                    item.tooltip.clone()
                };
                let btn = Button::new(("ext-status-item", ix))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Cpu)
                    .label(item.text.clone())
                    .tooltip(tip);
                if let Some(c_name) = cmd {
                    btn.on_click(cx.listener(move |this, _, _, _| {
                        this.ext_host.execute_command(c_name.clone());
                    }))
                } else {
                    btn
                }
            }))
            .when_some(editor_status, |d, status| {
                d.child(
                    div()
                        .id("status-goto-line")
                        .px_1()
                        .radius_control()
                        .cursor_pointer()
                        .hover(|s| s.bg(c::status_bar_fg().opacity(0.12)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_goto_line(window, cx);
                        }))
                        .child(format!("Ln {}, Col {}", status.line, status.column)),
                )
                .child(
                    div()
                        .id("status-wrap")
                        .px_1()
                        .radius_control()
                        .cursor_pointer()
                        .when(!self.soft_wrap, |d| d.opacity(0.7))
                        .hover(|s| s.bg(c::status_bar_fg().opacity(0.12)).opacity(1.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_soft_wrap(window, cx);
                        }))
                        .child(if self.soft_wrap { "Wrap" } else { "NoWrap" }),
                )
                .child(div().opacity(0.7).child(status.line_ending))
                .child(
                    h_flex()
                        .id("status-language")
                        .gap_1()
                        .px_1p5()
                        .row_compact()
                        .radius_control()
                        .cursor_pointer()
                        .hover(|s| s.bg(c::status_bar_fg().opacity(0.12)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.view = ViewKind::Editor;
                            this.active_editor()
                                .update(cx, |e, cx| e.toggle_language_picker(cx));
                            cx.notify();
                        }))
                        .child(dot(status.language.hsla()))
                        .child(status.language.label),
                )
            })
            .when_some(
                {
                    let running_count = self.threads.iter().filter(|t| t.running).count();
                    let target_ix = self
                        .threads
                        .get(self.active)
                        .filter(|t| t.running)
                        .map(|_| self.active)
                        .or_else(|| self.threads.iter().position(|t| t.running));
                    target_ix.map(|ix| {
                        let t = &self.threads[ix];
                        let label = if running_count > 1 {
                            format!("{running_count} running · {}", t.monitor.compact_label())
                        } else {
                            t.monitor.compact_label()
                        };
                        (ix, t.monitor.phase, label, phase_color(t.monitor.phase))
                    })
                },
                |d, (ix, phase, label, color)| {
                    d.child(
                        h_flex()
                            .id("status-model-monitor")
                            .gap_1p5()
                            .px_1p5()
                            .row_compact()
                            .radius_control()
                            .bg(c::status_bar_fg().opacity(0.1))
                            .cursor_pointer()
                            .text_color(c::on_status_bar(color))
                            .hover(|s| s.bg(c::status_bar_fg().opacity(0.18)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.active != ix {
                                    this.select(ix, cx);
                                }
                                if this.view != ViewKind::Chat {
                                    this.agent_dock_open = true;
                                }
                                cx.notify();
                            }))
                            .child(phase_indicator("status-bar-model-spin", phase))
                            .child(div().font_family(crate::MONO).child(label)),
                    )
                },
            )
            .child(match &self.backend {
                Backend::Starting => h_flex()
                    .gap_1p5()
                    .child(pulse_dot("backend-starting", c::on_status_bar(c::accent())))
                    .child("Starting agent backend…"),
                Backend::Ready { .. } => h_flex()
                    .gap_1p5()
                    .child(dot(c::on_status_bar(c::success())))
                    .child(format!("Velum runner · {}", self.active_provider().label())),
                Backend::Failed(error) => h_flex()
                    .gap_1p5()
                    .max_w(px(280.))
                    .text_color(c::on_status_bar(c::error()))
                    .child(dot(c::on_status_bar(c::error())))
                    .child(div().truncate().child(error.clone())),
            })
            .child(
                icon_button(
                    "status-agent-dock",
                    IconName::PanelRight,
                    "Toggle Agent Panel (Ctrl+Shift+A)",
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_agent_dock(cx))),
            )
            .child(
                icon_button("status-bell", IconName::Bell, "Notifications").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.notifications_open = !this.notifications_open;
                        this.palette_open = false;
                        this.quick_open_open = false;
                        cx.notify();
                    },
                )),
            )
    }
}

/// A thin vertical rule between groups of title-bar buttons.
fn group_divider() -> Div {
    div().w(px(1.)).h(px(16.)).mx_1().bg(c::border())
}
