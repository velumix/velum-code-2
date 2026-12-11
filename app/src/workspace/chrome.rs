//! Main window chrome: TitleBar, Left Sidebar (Files/Search/Threads + nav),
//! conversation history list, and Status Bar.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _, TitleBar,
};

use crate::palette as c;
use crate::sample::Entry;
use crate::updater;
use crate::workspace::agent_ui::{phase_color, phase_indicator};
use crate::workspace::{chip, chip_button, dot, icon_button, nav_row, pulse_dot, relative_time};
use crate::{Backend, SidebarMode, ViewKind, Workspace};

impl Workspace {
    pub(crate) fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title: SharedString = if self.view == ViewKind::Colab {
            "Google Colab".into()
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
        TitleBar::new()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .child(
                h_flex()
                    .gap_1()
                    .text_sm()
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
                    .child(div().text_color(c::text_placeholder()).child("/"))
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
                    .when(self.has_gojo_support(), |d| {
                        d.child(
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
                                this.gojo_menu_open = !this.gojo_menu_open;
                                this.branch_menu_open = false;
                                this.palette_open = false;
                                this.quick_open_open = false;
                                this.symbol_picker_open = false;
                                cx.notify();
                            })),
                        )
                    })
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
                    )
                    .child(
                        div()
                            .pl_3()
                            .max_w(px(260.))
                            .truncate()
                            .text_color(c::text_placeholder())
                            .child(title),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .pr_2()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.prevent_default();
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
                    .child(
                        div()
                            .rounded_md()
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
                            .rounded_md()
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
                            .rounded_md()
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
                            .text_xs()
                            .font_semibold()
                            .text_color(c::bg())
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default();
                            })
                            .on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.open_view(ViewKind::Settings, cx)
                                }),
                            )
                            .child("C"),
                    ),
            )
    }

    pub(crate) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.sidebar_mode;
        let tab_btn = |id: &'static str, icon: IconName, label: &'static str, active: bool| {
            h_flex()
                .id(id)
                .flex_1()
                .h(px(24.))
                .justify_center()
                .gap_1()
                .rounded_md()
                .text_xs()
                .font_semibold()
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(c::element_selected()).text_color(c::text())
                })
                .when(!active, |d| {
                    d.text_color(c::text_muted())
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                })
                .child(Icon::new(icon).xsmall())
                .child(label)
        };
        v_flex()
            .size_full()
            .bg(c::surface())
            .child(
                h_flex()
                    .h(px(34.))
                    .px_1p5()
                    .gap_1()
                    .flex_none()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        tab_btn(
                            "sidebar-tab-files",
                            IconName::Folder,
                            "Files",
                            mode == SidebarMode::Files,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar_mode = SidebarMode::Files;
                            this.save_shell_preferences();
                            cx.notify();
                        })),
                    )
                    .child(
                        tab_btn(
                            "sidebar-tab-search",
                            IconName::Search,
                            "Search",
                            mode == SidebarMode::Search,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_workspace_search(window, cx);
                        })),
                    )
                    .child(
                        tab_btn(
                            "sidebar-tab-threads",
                            IconName::Bot,
                            "Threads",
                            mode == SidebarMode::Threads,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar_mode = SidebarMode::Threads;
                            this.save_shell_preferences();
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_button("new-thread", IconName::Plus, "New agent thread").on_click(
                            cx.listener(|this, _, window, cx| {
                                if this.view != ViewKind::Chat {
                                    this.agent_dock_open = true;
                                }
                                this.new_thread(cx);
                                this.composer.update(cx, |s, cx| s.focus(window, cx));
                            }),
                        ),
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
                SidebarMode::Threads => {
                    let thread_filter = self
                        .thread_search
                        .read(cx)
                        .value()
                        .trim()
                        .to_ascii_lowercase();
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            h_flex().flex_none().px_1p5().pt_1p5().pb_1().child(
                                h_flex()
                                    .flex_1()
                                    .gap_1()
                                    .px_1p5()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(c::border())
                                    .bg(c::bg())
                                    .child(
                                        Icon::new(IconName::Search)
                                            .xsmall()
                                            .text_color(c::text_placeholder()),
                                    )
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Textarea::new(&self.thread_search)
                                                .appearance(false)
                                                .bordered(false),
                                        ),
                                    )
                                    .when(!thread_filter.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .id("thread-search-clear")
                                                .cursor_pointer()
                                                .text_color(c::text_placeholder())
                                                .hover(|s| s.text_color(c::text()))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.thread_search.update(cx, |s, cx| {
                                                        s.set_value("", window, cx)
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(Icon::new(IconName::Close).xsmall()),
                                        )
                                    }),
                            ),
                        )
                        .child(
                            v_flex()
                                .id("thread-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_1p5()
                                .gap_0p5()
                                .children(self.threads.iter().enumerate().filter_map(|(ix, t)| {
                                    if !thread_filter.is_empty()
                                        && !t.title.to_ascii_lowercase().contains(&thread_filter)
                                        && !t.bot.to_ascii_lowercase().contains(&thread_filter)
                                    {
                                        return None;
                                    }
                                    let active = ix == self.active;
                                    Some(
                                        v_flex()
                                            .id(("thread", ix))
                                            .px_2()
                                            .py_1p5()
                                            .gap_0p5()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .when(active, |d| d.bg(c::element_selected()))
                                            .when(!active, |d| {
                                                d.hover(|s| s.bg(c::element_hover()))
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.select(ix, cx)
                                            }))
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .child(if t.running {
                                                        pulse_dot(
                                                            ("thread-dot", ix),
                                                            phase_color(t.monitor.phase),
                                                        )
                                                        .into_any_element()
                                                    } else {
                                                        dot(c::text_placeholder())
                                                            .into_any_element()
                                                    })
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .truncate()
                                                            .text_sm()
                                                            .text_color(if active {
                                                                c::text()
                                                            } else {
                                                                c::text_muted()
                                                            })
                                                            .child(t.title.clone()),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .pl(px(15.))
                                                    .gap_1()
                                                    .text_xs()
                                                    .text_color(if t.running {
                                                        phase_color(t.monitor.phase)
                                                    } else {
                                                        c::text_placeholder()
                                                    })
                                                    .child(t.bot.clone())
                                                    .child("·")
                                                    .child(if t.running {
                                                        t.monitor.compact_label().into()
                                                    } else {
                                                        t.when.clone()
                                                    }),
                                            ),
                                    )
                                }))
                                .children(self.history_section(&thread_filter, cx)),
                        )
                        .into_any_element()
                }
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .p_1p5()
                    .gap_1()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        nav_row(
                            "nav-editor",
                            IconName::FileText,
                            "Editor",
                            None,
                            matches!(self.view, ViewKind::Editor | ViewKind::Notebook),
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.show_view(ViewKind::Editor, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "nav-colab",
                            IconName::Cpu,
                            "Colab",
                            self.colab_badge(cx),
                            self.view == ViewKind::Colab,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Colab, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "nav-github",
                            IconName::Github,
                            "GitHub",
                            None,
                            self.view == ViewKind::GitHub,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::GitHub, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "nav-diff",
                            IconName::Replace,
                            "Git",
                            None,
                            self.view == ViewKind::Diff,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Diff, cx))),
                    )
                    .child(
                        nav_row(
                            "kanban",
                            IconName::LayoutDashboard,
                            "Board",
                            self.board_badge(),
                            self.view == ViewKind::Kanban,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Kanban, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "automations",
                            IconName::Settings2,
                            "Auto",
                            self.automations_badge(),
                            self.view == ViewKind::Automations,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Automations, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "bots",
                            IconName::Bot,
                            "Bots",
                            self.bots_badge(),
                            self.view == ViewKind::Bots,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Bots, cx))),
                    )
                    .child(
                        nav_row(
                            "team",
                            IconName::User,
                            "Team",
                            self.team_badge(),
                            self.view == ViewKind::Team,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_view(ViewKind::Team, cx))),
                    )
                    .child(
                        nav_row(
                            "memory",
                            IconName::BookOpen,
                            "Memory",
                            self.memory_badge(),
                            self.view == ViewKind::Memory,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Memory, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "extensions",
                            IconName::Globe,
                            "Ext",
                            self.extensions_badge(),
                            self.view == ViewKind::Extensions,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Extensions, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "settings",
                            IconName::Settings,
                            "Settings",
                            None,
                            self.view == ViewKind::Settings,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Settings, cx)),
                        ),
                    ),
            )
    }

    /// Saved conversations from earlier sessions, below the live threads.
    pub(crate) fn history_section(&self, filter: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let open: std::collections::HashSet<&str> = self
            .threads
            .iter()
            .filter_map(|t| t.tab.as_deref())
            .collect();
        let rows: Vec<AnyElement> = self
            .history
            .iter()
            .filter(|saved| !open.contains(saved.tab.as_str()))
            .filter(|saved| {
                filter.is_empty()
                    || saved.title.to_ascii_lowercase().contains(filter)
                    || saved.workspace.to_ascii_lowercase().contains(filter)
            })
            .take(30)
            .map(|saved| {
                let tab = saved.tab.clone();
                let forget_tab = saved.tab.clone();
                let folder = saved
                    .workspace
                    .trim_end_matches(['\\', '/'])
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                v_flex()
                    .id((ElementId::from("history"), tab.clone()))
                    .px_2()
                    .py_1p5()
                    .gap_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.resume(tab.clone(), cx)))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(
                                Icon::new(IconName::Inbox)
                                    .xsmall()
                                    .text_color(c::text_placeholder()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_sm()
                                    .text_color(c::text_muted())
                                    .child(saved.title.clone()),
                            )
                            .child(
                                div()
                                    .id((ElementId::from("history-forget"), forget_tab.clone()))
                                    .p_0p5()
                                    .rounded_sm()
                                    .text_color(c::text_placeholder())
                                    .hover(|s| s.bg(c::element()).text_color(c::red()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.forget_history(forget_tab.clone(), cx);
                                    }))
                                    .child(Icon::new(IconName::Close).xsmall()),
                            ),
                    )
                    .child(
                        h_flex()
                            .pl(px(22.))
                            .gap_1()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(folder)
                            .child("·")
                            .child(relative_time(saved.modified)),
                    )
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            return rows;
        }
        let mut section = vec![h_flex()
            .pt_2()
            .pb_1()
            .px_2()
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(c::text_placeholder())
                    .child("HISTORY"),
            )
            .into_any_element()];
        section.extend(rows);
        section
    }

    pub(crate) fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor_status = self.active_editor().read(cx).active_status(cx);
        h_flex()
            .h(px(26.))
            .flex_none()
            .px_2()
            .gap_3()
            .bg(c::surface())
            .border_t_1()
            .border_color(c::border())
            .text_xs()
            .text_color(c::text_muted())
            .child(
                icon_button(
                    "toggle-sidebar",
                    IconName::PanelLeft,
                    "Toggle Explorer (Ctrl+B)",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_open = !this.sidebar_open;
                    this.save_shell_preferences();
                    cx.notify();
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
                    (IconName::CircleCheck, c::green(), "No problems".to_string())
                } else if errors > 0 && warnings > 0 {
                    (
                        IconName::CircleX,
                        c::red(),
                        format!(
                            "{errors} err{} · {warnings} warn{}",
                            if errors == 1 { "" } else { "s" },
                            if warnings == 1 { "" } else { "s" }
                        ),
                    )
                } else if errors > 0 {
                    (
                        IconName::CircleX,
                        c::red(),
                        format!("{errors} error{}", if errors == 1 { "" } else { "s" }),
                    )
                } else {
                    (
                        IconName::TriangleAlert,
                        c::yellow(),
                        format!("{warnings} warning{}", if warnings == 1 { "" } else { "s" }),
                    )
                };
                h_flex()
                    .id("problems")
                    .gap_1()
                    .cursor_pointer()
                    .hover(|s| s.text_color(c::text()))
                    .child(Icon::new(icon).xsmall().text_color(color))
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
                        .text_color(c::accent())
                        .child(pulse_dot("ext-progress-dot", c::accent()))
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
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(c::text_muted())
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_goto_line(window, cx);
                        }))
                        .child(format!("Ln {}, Col {}", status.line, status.column)),
                )
                .child(
                    div()
                        .id("status-wrap")
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(if self.soft_wrap {
                            c::accent()
                        } else {
                            c::text_placeholder()
                        })
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_soft_wrap(window, cx);
                        }))
                        .child(if self.soft_wrap { "Wrap" } else { "NoWrap" }),
                )
                .child(
                    div()
                        .text_color(c::text_placeholder())
                        .child(status.line_ending),
                )
                .child(
                    h_flex()
                        .id("status-language")
                        .gap_1()
                        .px_1p5()
                        .h(px(20.))
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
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
                            .h(px(20.))
                            .rounded_sm()
                            .bg(c::element())
                            .cursor_pointer()
                            .text_color(color)
                            .hover(|s| s.bg(c::element_hover()))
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
                    .child(pulse_dot("backend-starting", c::accent()))
                    .child("Starting agent backend…"),
                Backend::Ready { .. } => h_flex()
                    .gap_1p5()
                    .child(dot(c::green()))
                    .child(format!("Velum runner · {}", self.active_provider().label())),
                Backend::Failed(error) => h_flex()
                    .gap_1p5()
                    .max_w(px(280.))
                    .text_color(c::red())
                    .child(dot(c::red()))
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
