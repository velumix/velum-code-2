//! Floating drawers and title-bar popovers: Problems/Notifications,
//! Thread More menu, Git Branch switcher, Gojo Sync menu, and Recent Workspaces.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use gpui_kit_assets::IconName as KitIcon;

use super::folder_name;
use crate::ui::UiStyled as _;
use crate::workspace::format_tokens;
use crate::{palette as c, SidebarMode, ViewKind, Workspace, CONTENT_WIDTH, MONO};

impl Workspace {
    /// Live LSP problems and session notices; click any row to jump to it.
    pub(crate) fn notifications_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.notifications_open {
            return div().into_any_element();
        }
        let mut problems = self.editor.read(cx).problems();
        if self.editor_split_open {
            for p in self.editor_split.read(cx).problems() {
                if !problems.iter().any(|existing| {
                    existing.path == p.path
                        && existing.line == p.line
                        && existing.column == p.column
                        && existing.message == p.message
                }) {
                    problems.push(p);
                }
            }
        }
        let problem_rows: Vec<AnyElement> = problems
            .into_iter()
            .take(25)
            .enumerate()
            .map(|(ix, prob)| {
                let path = prob.path.clone();
                let line = prob.line;
                let col = prob.column;
                let (icon, color) = match prob.severity {
                    gpui_component::highlighter::DiagnosticSeverity::Error => {
                        (IconName::CircleX, c::red())
                    }
                    gpui_component::highlighter::DiagnosticSeverity::Warning => {
                        (IconName::TriangleAlert, c::yellow())
                    }
                    _ => (IconName::Info, c::accent()),
                };
                h_flex()
                    .id(("lsp-problem", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.notifications_open = false;
                        this.open_in_editor(path.clone(), Some(line), Some(col), window, cx);
                    }))
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_label()
                            .text_color(c::text())
                            .child(prob.message),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(format!("{}:{}:{}", prob.rel, line, col)),
                    )
                    .into_any_element()
            })
            .collect();
        let rows: Vec<AnyElement> = self
            .notifications
            .iter()
            .rev()
            .take(20)
            .enumerate()
            .map(|(ix, note)| {
                let tab = note.tab.clone();
                h_flex()
                    .id(("notification", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .child(
                        Icon::new(if note.error {
                            IconName::CircleX
                        } else {
                            IconName::Info
                        })
                        .xsmall()
                        .text_color(if note.error {
                            c::red()
                        } else {
                            c::text_subtle()
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_label()
                            .text_color(c::text_muted())
                            .child(note.text.clone()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(tab) = &tab {
                            if let Some(pos) = this
                                .threads
                                .iter()
                                .position(|t| t.tab.as_deref() == Some(tab.as_str()))
                            {
                                this.notifications_open = false;
                                this.select(pos, cx);
                            }
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        let has_problems = !problem_rows.is_empty();
        div()
            .absolute()
            .inset_0()
            .pt(px(46.))
            .px_6()
            .flex()
            .items_start()
            .justify_center()
            .bg(c::overlay())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
            )
            .child(
                v_flex()
                    .id("problems-and-notifications")
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .p_1p5()
                    .gap_0p5()
                    .when(has_problems, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_caption()
                                .font_semibold()
                                .text_color(c::text_muted())
                                .child(format!("PROBLEMS ({})", problem_rows.len())),
                        )
                        .children(problem_rows)
                        .child(div().my_1().h(px(1.)).bg(c::border()))
                    })
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .child(
                                div()
                                    .flex_1()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("NOTIFICATIONS"),
                            )
                            .child(
                                Button::new("notifications-clear")
                                    .ghost()
                                    .xsmall()
                                    .label("Clear")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.notifications.clear();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_meta()
                                .text_color(c::text_muted())
                                .child("No notifications yet."),
                        )
                    })
                    .children(rows),
            )
            .into_any_element()
    }

    /// The agent toolbar's compact "More" popover menu.
    pub(crate) fn more_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.more_menu {
            return div().into_any_element();
        }
        let thread = self.threads.get(self.active);
        let running = thread.is_some_and(|t| t.running);
        let has_reply = thread.is_some_and(|t| {
            t.entries
                .iter()
                .any(|e| matches!(e, crate::sample::Entry::Assistant(s) if !s.trim().is_empty()))
        });
        let has_prompt = thread.is_some_and(|t| {
            t.entries
                .iter()
                .any(|e| matches!(e, crate::sample::Entry::User(s) if !s.trim().is_empty()))
        });
        let usage_text = thread.and_then(|t| {
            let used = t.context_used?;
            let prefix = if t.context_estimated { "~" } else { "" };
            Some(match t.context_window {
                Some(win) if win > 0 => {
                    format!(
                        "{prefix}{} / {} tokens",
                        format_tokens(used),
                        format_tokens(win)
                    )
                }
                _ => format!("{prefix}{} tokens", format_tokens(used)),
            })
        });

        let menu_row = |id: &'static str, icon: IconName, label: &'static str, danger: bool| {
            h_flex()
                .id(id)
                .px_2p5()
                .py_1p5()
                .gap_2()
                .items_center()
                .radius_control()
                .cursor_pointer()
                .text_label()
                .text_color(if danger { c::red() } else { c::text() })
                .hover(|s| s.bg(c::element_hover()))
                .child(Icon::new(icon).xsmall().text_color(if danger {
                    c::red()
                } else {
                    c::text_subtle()
                }))
                .child(label)
        };

        let mut card = v_flex()
            .w(px(236.))
            .radius_surface()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::elevated())
            .shadow_lg()
            .p_1()
            .gap_0p5();

        if has_reply {
            card = card.child(
                menu_row("more-copy-reply", IconName::Copy, "Copy last reply", false).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.more_menu = false;
                        this.copy_last_reply(cx);
                    }),
                ),
            );
        }
        if !running && has_prompt {
            card = card.child(
                h_flex()
                    .id("more-regenerate")
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .radius_control()
                    .cursor_pointer()
                    .text_label()
                    .text_color(c::text())
                    .hover(|s| s.bg(c::element_hover()))
                    .child(
                        Icon::new(KitIcon::RotateCcw)
                            .xsmall()
                            .text_color(c::text_subtle()),
                    )
                    .child("Regenerate last turn")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.more_menu = false;
                        this.regenerate_last_turn(window, cx);
                    })),
            );
        }
        if running {
            card = card.child(
                menu_row("more-stop", IconName::Square, "Stop current turn", true).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.more_menu = false;
                        this.stop(cx);
                    }),
                ),
            );
        }

        card = card
            .child(
                menu_row(
                    "more-threads-sidebar",
                    IconName::PanelLeft,
                    "Pin threads in sidebar",
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.more_menu = false;
                    if this.view.is_studio_panel() {
                        this.show_view(ViewKind::Editor, cx);
                    }
                    this.sidebar_open = true;
                    this.sidebar_mode = SidebarMode::Threads;
                    this.save_shell_preferences();
                    cx.notify();
                })),
            )
            .child(div().my_0p5().h(px(1.)).bg(c::border()))
            .child(
                menu_row("more-close", IconName::Close, "Close this thread", false).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.more_menu = false;
                        this.close_thread(cx);
                    }),
                ),
            );

        if let Some(usage) = usage_text {
            card = card.child(div().my_0p5().h(px(1.)).bg(c::border())).child(
                div()
                    .px_2p5()
                    .py_1()
                    .font_family(MONO)
                    .text_caption()
                    .text_color(c::text_subtle())
                    .child(usage),
            );
        }

        div()
            .flex_none()
            .bg(c::bg())
            .px_3()
            .pt_1p5()
            .flex()
            .justify_end()
            .child(card)
            .into_any_element()
    }

    /// Floating Git Branch Switcher & New Branch popover triggered by the title-bar branch chip.
    pub(crate) fn branch_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.branch_menu_open {
            return div().into_any_element();
        }
        let filter = self
            .branch_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let filtered = self.filtered_branches(cx);
        let selected = if filtered.is_empty() {
            0
        } else {
            self.modal_selected_index.min(filtered.len() - 1)
        };
        let rows: Vec<AnyElement> = filtered
            .into_iter()
            .enumerate()
            .map(|(ix, br)| {
                let name = br.name.clone();
                let current = br.is_current;
                let is_sel = ix == selected;
                h_flex()
                    .id(("branch-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .when(is_sel, |d| d.bg(c::element_selected()))
                    .when(!is_sel, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !current {
                            this.checkout_git_branch(name.clone(), window, cx);
                        } else {
                            this.close_branch_menu(window, cx);
                        }
                    }))
                    .child(
                        Icon::new(if current {
                            IconName::Check
                        } else {
                            IconName::Github
                        })
                        .xsmall()
                        .text_color(if current {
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
                            .text_color(c::text())
                            .child(br.name.clone()),
                    )
                    .when_some(br.upstream.clone(), |d, up| {
                        d.child(div().text_meta().text_color(c::text_subtle()).child(up))
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .inset_0()
            .pt(px(38.))
            .pl(px(160.))
            .flex()
            .items_start()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_branch_menu(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(340.))
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .px_1()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("GIT BRANCHES"),
                            )
                            .child(
                                Button::new("branch-menu-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_branch_menu(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex_1()
                                    .radius_control()
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .bg(c::bg())
                                    .px_1p5()
                                    .child(
                                        Textarea::new(&self.branch_input)
                                            .appearance(false)
                                            .bordered(false),
                                    ),
                            )
                            .child(
                                Button::new("branch-create-btn")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("New")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.create_new_branch(window, cx);
                                    })),
                            ),
                    )
                    .when_some(self.branch_error.clone(), |d, err| {
                        d.child(div().px_1().text_meta().text_color(c::red()).child(err))
                    })
                    .child(div().h(px(1.)).bg(c::border()))
                    .child(
                        v_flex()
                            .id("branch-menu-scroll")
                            .max_h(px(280.))
                            .overflow_y_scroll()
                            .track_scroll(&self.modal_scroll)
                            .gap_0p5()
                            .when(rows.is_empty(), |d| {
                                let msg = if filter.is_empty() {
                                    "No local branches found."
                                } else {
                                    "No matching branches — press Enter or New to create."
                                };
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .child(msg),
                                )
                            })
                            .children(rows),
                    ),
            )
            .into_any_element()
    }

    /// Floating Gojo Roblox Studio sync popover (`gojo --pull` / `gojo --push`).
    pub(crate) fn gojo_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.gojo_menu_open {
            return div().into_any_element();
        }
        use crate::toolchains::GojoAction;
        let actions = [
            (
                "gojo-pull",
                IconName::ArrowDown,
                GojoAction::Pull,
                "Pull Studio scripts into place.json / src/",
            ),
            (
                "gojo-push",
                IconName::ArrowUp,
                GojoAction::Push,
                "Save open files and push local Luau scripts to Studio",
            ),
            (
                "gojo-dry-run",
                IconName::Eye,
                GojoAction::PushDryRun,
                "Preview push targets without modifying Studio",
            ),
            (
                "gojo-push-create",
                IconName::Plus,
                GojoAction::PushCreate,
                "Push local scripts and create missing ones in Studio",
            ),
        ];

        div()
            .absolute()
            .inset_0()
            .pt(px(38.))
            .pl(px(250.))
            .flex()
            .items_start()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(340.))
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .p_2()
                    .gap_1()
                    .child(
                        h_flex()
                            .px_1()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::accent())
                                    .child("GOJO · ROBLOX STUDIO SYNC"),
                            )
                            .child(
                                Button::new("gojo-menu-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.gojo_menu_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .children(actions.into_iter().map(|(id, icon, action, desc)| {
                        h_flex()
                            .id(id)
                            .gap_2()
                            .px_2()
                            .py_1p5()
                            .radius_control()
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_gojo_action(action, cx);
                            }))
                            .child(Icon::new(icon).xsmall().text_color(c::accent()))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_label()
                                            .text_color(c::text())
                                            .child(action.label()),
                                    )
                                    .child(
                                        div()
                                            .text_meta()
                                            .text_color(c::text_subtle())
                                            .truncate()
                                            .child(desc),
                                    ),
                            )
                    }))
                    .when(self.gojo_busy, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_meta()
                                .text_color(c::accent())
                                .child("Running Gojo sync…"),
                        )
                    })
                    .when_some(self.gojo_notice.clone(), |d, (msg, is_err)| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .radius_control()
                                .bg(c::bg())
                                .border_1()
                                .border_color(if is_err { c::red() } else { c::green() })
                                .text_meta()
                                .text_color(if is_err { c::red() } else { c::green() })
                                .child(msg),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Floating Recent Workspaces switcher popover triggered by the title-bar
    /// project chip or `Ctrl+Alt+O`.
    pub(crate) fn workspace_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.workspace_menu_open {
            return div().into_any_element();
        }
        let current = self.workspace_path();
        let rows: Vec<AnyElement> = self
            .recent_workspaces
            .iter()
            .enumerate()
            .map(|(ix, ws)| {
                let is_active = ws.eq_ignore_ascii_case(&current);
                let name = folder_name(ws);
                let switch_path = ws.clone();
                let remove_path = ws.clone();
                h_flex()
                    .id(("recent-ws-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .radius_control()
                    .cursor_pointer()
                    .when(is_active, |d| d.bg(c::element_selected()))
                    .when(!is_active, |d| d.hover(|s| s.bg(c::element_hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.switch_workspace_to(switch_path.clone(), cx);
                    }))
                    .child(
                        Icon::new(if is_active {
                            IconName::Check
                        } else {
                            IconName::Folder
                        })
                        .xsmall()
                        .text_color(if is_active {
                            c::accent()
                        } else {
                            c::text_subtle()
                        }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_label()
                                    .text_color(c::text())
                                    .truncate()
                                    .child(if name.is_empty() { ws.clone() } else { name }),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .truncate()
                                    .child(ws.clone()),
                            ),
                    )
                    .when(!is_active, |row| {
                        row.child(
                            div()
                                .id(("recent-ws-remove", ix))
                                .p_0p5()
                                .radius_control()
                                .text_color(c::text_subtle())
                                .hover(|s| s.bg(c::element()).text_color(c::red()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_recent_workspace(&remove_path, cx);
                                }))
                                .child(Icon::new(IconName::Close).xsmall()),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .inset_0()
            .pt(px(38.))
            .pl(px(96.))
            .flex()
            .items_start()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
            )
            .child(
                v_flex()
                    .w(px(380.))
                    .radius_surface()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::elevated())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .p_2()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .px_1()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child("RECENT WORKSPACES (Ctrl+Alt+O)"),
                            )
                            .child(
                                Button::new("ws-menu-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(KitIcon::X)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.workspace_menu_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("recent-ws-scroll")
                            .max_h(px(280.))
                            .overflow_y_scroll()
                            .gap_0p5()
                            .when(rows.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .child("No recent workspaces yet."),
                                )
                            })
                            .children(rows),
                    )
                    .child(div().h(px(1.)).bg(c::border()))
                    .child(
                        h_flex().gap_2().child(
                            Button::new("ws-open-another")
                                .primary()
                                .xsmall()
                                .icon(IconName::FolderOpen)
                                .label("Open Another Folder…")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.workspace_menu_open = false;
                                    this.choose_workspace_folder(cx);
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }
}
