//! Main window chrome: TitleBar, Left Sidebar (Files/Search/Threads + nav),
//! conversation history list, and Status Bar.
mod chats;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::hud::HudMaterial;
use crate::palette as c;
use crate::sample::Entry;
use crate::tray;
use crate::ui::UiStyled as _;
use crate::workspace::agent_ui::{phase_color, phase_indicator};
use crate::workspace::{
    activity_item, activity_item_with_status, chip, chip_button, dot, icon_button, pulse_dot,
    ActivityStatusDot, ACTIVITY_BAR_WIDTH,
};
use crate::{Backend, SidebarMode, ViewKind, Workspace};

impl Workspace {
    pub(crate) fn title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active_thread_title = || {
            self.threads
                .get(self.active)
                .map(|thread| thread.title.clone())
                .unwrap_or_else(|| "Velum Code".into())
        };
        let title: SharedString = match self.view {
            ViewKind::Dashboard => "Dashboard".into(),
            ViewKind::Colab => "Google Colab".into(),
            ViewKind::Gojo => "Gojo Studio".into(),
            ViewKind::Beads => "Velum Beads".into(),
            ViewKind::Email => "Email Inbox".into(),
            ViewKind::GitHub => "GitHub Hub".into(),
            ViewKind::Diff => "Source Control".into(),
            ViewKind::Kanban => "Kanban Board".into(),
            ViewKind::Automations => "Automations".into(),
            ViewKind::Bots => "Bots".into(),
            ViewKind::Team => "Team Room".into(),
            ViewKind::Memory => "Memory".into(),
            ViewKind::Extensions => "Extensions".into(),
            ViewKind::Settings => "Settings".into(),
            ViewKind::Notebook => {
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
            }
            ViewKind::Editor => {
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
                    active_thread_title()
                }
            }
            ViewKind::Chat => active_thread_title(),
        };
        let project = self
            .workspace_path()
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_owned();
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
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_workspace_menu(window, cx);
                            })),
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
                                    this.toggle_branch_menu(window, cx);
                                },
                            )),
                        )
                    })
                    .children(self.update_chip(cx)),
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
                        icon_button("search", IconName::Search, "Command Palette (Ctrl+Shift+P)")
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
                    .child(
                        div()
                            .relative()
                            .radius_control()
                            .when(self.title_tools_menu_open, |d| d.bg(c::element_selected()))
                            .child(
                                icon_button(
                                    "title-tools-menu",
                                    IconName::LayoutDashboard,
                                    "Layout & Workspace Actions",
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        let opening = !this.title_tools_menu_open;
                                        this.close_all_overlays(window, cx);
                                        this.title_tools_menu_open = opening;
                                        cx.notify();
                                    },
                                )),
                            ),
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
        let more_studio_active = self.activity_more_menu_open
            || matches!(
                self.view,
                ViewKind::Kanban
                    | ViewKind::Automations
                    | ViewKind::Bots
                    | ViewKind::Team
                    | ViewKind::Memory
            );
        let more_badge = self
            .board_badge()
            .or_else(|| self.automations_badge())
            .or_else(|| self.bots_badge())
            .or_else(|| self.team_badge())
            .or_else(|| self.memory_badge())
            .map(|_| "•".to_owned());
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
                    "activity-dashboard",
                    IconName::LayoutDashboard,
                    "Dashboard",
                    self.view == ViewKind::Dashboard,
                    None,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Dashboard, cx))),
            )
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
                    IconName::Bot,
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
            .child(div().mx_2p5().my_1().h(px(1.)).bg(c::border()))
            .child({
                let beads_live = self.beads_live_activity();
                let beads_status = if beads_live.is_actively_working() {
                    Some(ActivityStatusDot::Pulse {
                        id: "activity-beads-live",
                        color: c::green(),
                    })
                } else if beads_live.unread_mail > 0
                    || beads_live.pending_peer_handoffs > 0
                    || beads_live.convoy_paused
                {
                    Some(ActivityStatusDot::Static(c::yellow()))
                } else {
                    None
                };
                let beads_badge = if beads_live.convoy_running && beads_live.active_workers > 0 {
                    Some(beads_live.active_workers.to_string())
                } else if let Some(ready) = self.beads_badge() {
                    Some(ready)
                } else if beads_live.unread_mail > 0 {
                    Some(beads_live.unread_mail.to_string())
                } else {
                    None
                };
                activity_item_with_status(
                    "activity-beads",
                    IconName::CircleCheck,
                    "Velum Beads",
                    self.view == ViewKind::Beads,
                    beads_badge,
                    beads_status,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Beads, cx)))
            })
            .child(
                activity_item(
                    "activity-gojo",
                    IconName::Frame,
                    "Gojo (Roblox Studio)",
                    self.view == ViewKind::Gojo,
                    self.gojo_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Gojo, cx))),
            )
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
                    "activity-email",
                    IconName::Inbox,
                    "Email Inbox",
                    self.view == ViewKind::Email,
                    self.email_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Email, cx))),
            )
            .child(
                activity_item(
                    "activity-more",
                    IconName::Ellipsis,
                    "More Studios (Kanban, Automations, Bots, Team, Memory, Forge)",
                    more_studio_active,
                    more_badge,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let opening = !this.activity_more_menu_open;
                    this.close_all_overlays(window, cx);
                    this.activity_more_menu_open = opening;
                    cx.notify();
                })),
            )
            .child(div().flex_1())
            .child(
                activity_item(
                    "activity-extensions",
                    IconName::Globe,
                    "Extensions (Ctrl+Shift+X)",
                    self.view == ViewKind::Extensions,
                    self.extensions_badge(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Extensions, cx))),
            )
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
            .child({
                let active_label = self.remote_active_badge();
                let is_active = active_label.is_some();
                let label = active_label.unwrap_or_else(|| "Remote / QR".to_string());
                h_flex()
                    .id("status-remote-active")
                    .gap_1()
                    .px_1p5()
                    .h(px(20.))
                    .rounded_sm()
                    .bg(if is_active {
                        c::element()
                    } else {
                        c::status_bar_fg().opacity(0.08)
                    })
                    .cursor_pointer()
                    .text_color(if is_active {
                        c::on_status_bar(c::green())
                    } else {
                        c::status_bar_fg().opacity(0.75)
                    })
                    .hover(move |s| {
                        s.bg(if is_active {
                            c::element_hover()
                        } else {
                            c::status_bar_fg().opacity(0.16)
                        })
                        .opacity(1.)
                    })
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new(
                            "Remote Access & Tailscale QR Connect",
                        )
                        .build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_category = crate::SettingsCategory::RemoteAccess;
                        this.show_view(ViewKind::Settings, cx);
                        this.refresh_remote_status(cx);
                    }))
                    .child(dot(if is_active {
                        c::on_status_bar(c::green())
                    } else {
                        c::text_subtle()
                    }))
                    .child(label)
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
                                this.show_view(ViewKind::Colab, cx);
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
                            this.show_view(ViewKind::Colab, cx);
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
                    let live = self.beads_live_activity();
                    let show = live.convoy_running
                        || live.pinned_bead_id.is_some()
                        || live.unread_mail > 0
                        || live.convoy_paused
                        || live.pending_peer_handoffs > 0;
                    show.then_some(live)
                },
                |d, live| {
                    let open_beads_hub = live.convoy_running || live.pinned_bead_id.is_none();
                    let unread_mail = live.unread_mail;
                    let silent_workers = live.silent_workers;
                    let is_chat_working = live.chat_working_bead_id.is_some();
                    let (leading_dot, primary_label, primary_color, tip): (
                        AnyElement,
                        String,
                        Hsla,
                        &'static str,
                    ) = if live.convoy_running {
                        (
                            pulse_dot("status-beads-convoy-dot", c::on_status_bar(c::green()))
                                .into_any_element(),
                            format!(
                                "Convoy · {} active ({}/{})",
                                live.active_workers, live.completed_workers, live.total_workers
                            ),
                            c::on_status_bar(c::green()),
                            "Autonomous Beads Convoy running — click to open Beads Hub",
                        )
                    } else if let Some(ref bead_id) = live.pinned_bead_id {
                        let indicator = if is_chat_working {
                            pulse_dot("status-beads-chat-dot", c::on_status_bar(c::green()))
                                .into_any_element()
                        } else {
                            dot(c::on_status_bar(c::accent())).into_any_element()
                        };
                        let color = if is_chat_working {
                            c::on_status_bar(c::green())
                        } else {
                            c::on_status_bar(c::accent())
                        };
                        (
                            indicator,
                            format!("Bead {bead_id}"),
                            color,
                            "Pinned Velum Bead — click to open Beads Drawer or Hub",
                        )
                    } else if live.convoy_paused {
                        (
                            dot(c::on_status_bar(c::yellow())).into_any_element(),
                            "Convoy paused".to_string(),
                            c::on_status_bar(c::yellow()),
                            "Autonomous Beads Convoy paused — click to open Beads Hub",
                        )
                    } else if unread_mail > 0 {
                        (
                            dot(c::on_status_bar(c::yellow())).into_any_element(),
                            format!("{unread_mail} mail"),
                            c::on_status_bar(c::yellow()),
                            "Unread Beads agent mail — click to open Beads Hub",
                        )
                    } else {
                        let count = live.pending_peer_handoffs;
                        (
                            dot(c::on_status_bar(c::yellow())).into_any_element(),
                            format!("{count} handoff{}", if count == 1 { "" } else { "s" }),
                            c::on_status_bar(c::yellow()),
                            "Pending Beads peer handoffs — click to open Beads Hub",
                        )
                    };
                    let show_mail_suffix = unread_mail > 0
                        && (live.convoy_running
                            || live.pinned_bead_id.is_some()
                            || live.convoy_paused);
                    d.child(
                        h_flex()
                            .id("status-beads-activity")
                            .gap_1p5()
                            .px_1p5()
                            .row_compact()
                            .radius_control()
                            .bg(c::status_bar_fg().opacity(0.1))
                            .cursor_pointer()
                            .text_color(primary_color)
                            .hover(|s| s.bg(c::status_bar_fg().opacity(0.18)))
                            .tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if open_beads_hub {
                                    this.show_view(ViewKind::Beads, cx);
                                } else if this.view == ViewKind::Chat || this.agent_dock_open {
                                    this.toggle_chat_beads_drawer(Some(window), cx);
                                } else {
                                    this.show_view(ViewKind::Beads, cx);
                                }
                            }))
                            .child(leading_dot)
                            .child(div().font_family(crate::MONO).child(primary_label))
                            .when(live.convoy_running && silent_workers > 0, |row| {
                                row.child(
                                    div()
                                        .text_color(c::on_status_bar(c::yellow()))
                                        .child(format!("· {silent_workers} silent")),
                                )
                            })
                            .when(show_mail_suffix, |row| {
                                row.child(
                                    h_flex()
                                        .items_center()
                                        .gap_1()
                                        .text_color(c::on_status_bar(c::yellow()))
                                        .child("·")
                                        .child(dot(c::on_status_bar(c::yellow())))
                                        .child(format!("{unread_mail} mail")),
                                )
                            }),
                    )
                },
            )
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
                                this.reveal_agent_dock();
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
            .child({
                let bell_errors = self.notifications.iter().filter(|n| n.error).count();
                div()
                    .relative()
                    .child(
                        icon_button(
                            "status-bell",
                            IconName::Bell,
                            if bell_errors > 0 {
                                "Notifications — errors waiting"
                            } else {
                                "Notifications"
                            },
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let opening = !this.notifications_open;
                            this.close_all_overlays(window, cx);
                            this.notifications_open = opening;
                            cx.notify();
                        })),
                    )
                    .when(bell_errors > 0 || !self.notifications.is_empty(), |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(2.))
                                .right(px(2.))
                                .size(px(6.))
                                .rounded_full()
                                .bg(if bell_errors > 0 {
                                    c::red()
                                } else {
                                    c::accent()
                                }),
                        )
                    })
            })
    }
}
