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
            .gap_0p5()
            .child(
                menu_row("more-rename-chat", IconName::Replace, "Rename chat", false).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.more_menu = false;
                        this.begin_chat_title_edit(window, cx);
                    }),
                ),
            );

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
                    "Toggle Chats sidebar",
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.more_menu = false;
                    if this.view.is_studio_panel() {
                        this.show_view(ViewKind::Chat, cx);
                    }
                    if this.sidebar_open && this.sidebar_mode == SidebarMode::Threads {
                        this.sidebar_open = false;
                    } else {
                        this.sidebar_open = true;
                        this.sidebar_mode = SidebarMode::Threads;
                    }
                    this.save_shell_preferences();
                    cx.notify();
                })),
            )
            .child(div().my_0p5().h(px(1.)).bg(c::border()))
            .child(
                menu_row("more-close", IconName::Close, "Close this chat", false).on_click(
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

    /// Floating Gojo Roblox Studio sync popover (native Rust bridge).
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
                                Button::new("gojo-open-dashboard")
                                    .primary()
                                    .xsmall()
                                    .label("Live Dashboard")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.gojo_menu_open = false;
                                        this.show_view(ViewKind::Gojo, cx);
                                    })),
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
                    .child(
                        h_flex()
                            .pt_1()
                            .border_t_1()
                            .border_color(c::border())
                            .gap_1()
                            .child(
                                Button::new("gojo-play-btn")
                                    .ghost()
                                    .xsmall()
                                    .label("▶ Play")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_gojo_extra("playtest_start", cx);
                                    })),
                            )
                            .child(
                                Button::new("gojo-stop-btn")
                                    .ghost()
                                    .xsmall()
                                    .label("■ Stop")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_gojo_extra("playtest_stop", cx);
                                    })),
                            )
                            .child(
                                Button::new("gojo-snap-btn")
                                    .ghost()
                                    .xsmall()
                                    .label("Snapshot")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_gojo_extra("snapshot", cx);
                                    })),
                            )
                            .child(
                                Button::new("gojo-output-btn")
                                    .ghost()
                                    .xsmall()
                                    .label("Output")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_gojo_extra("output", cx);
                                    })),
                            )
                            .child(
                                Button::new("gojo-tree-btn")
                                    .ghost()
                                    .xsmall()
                                    .label("Inspect Tree")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_gojo_extra("tree", cx);
                                    })),
                            )
                            .child(
                                Button::new("gojo-doc-btn")
                                    .ghost()
                                    .xsmall()
                                    .label("Doctor")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_gojo_extra("doctor", cx);
                                    })),
                            ),
                    )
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

    /// Floating Velum Forge 3D Asset Studio popover triggered by the title-bar `Forge` chip.
    pub(crate) fn forge_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.forge_menu_open {
            return div().into_any_element();
        }
        let report = self.forge_report.clone();
        let active_kind = self.forge_kind;
        let active_tier = self.forge_tier;
        let kind_chip = |id: &'static str, lbl: &'static str, val: &'static str| {
            let btn = Button::new(id).xsmall().label(lbl);
            let btn = if active_kind == val {
                btn.primary()
            } else {
                btn.ghost()
            };
            btn.on_click(cx.listener(move |this, _, _, cx| {
                this.forge_kind = val;
                cx.notify();
            }))
        };
        let tier_chip = |id: &'static str, lbl: &'static str, val: &'static str| {
            let btn = Button::new(id).xsmall().label(lbl);
            let btn = if active_tier == val {
                btn.primary()
            } else {
                btn.ghost()
            };
            btn.on_click(cx.listener(move |this, _, _, cx| {
                this.forge_tier = val;
                cx.notify();
            }))
        };

        let status_summary = match &report {
            Some(r) => format!(
                "Blender: {} · CAD Venv: {} · {} asset(s) · {} skills",
                if r.blender_exe.is_some() {
                    "ready"
                } else {
                    "missing"
                },
                if r.python_exe.is_some() || r.vforge_cli.is_some() {
                    "ready"
                } else {
                    "missing"
                },
                r.assets.len(),
                r.skills_bundled_count
            ),
            None => "Scanning Blender & Velum Forge assets…".into(),
        };

        let mut card = v_flex()
            .w(px(420.))
            .max_h(px(540.))
            .radius_surface()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::elevated())
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_caption()
                            .font_semibold()
                            .text_color(c::purple())
                            .child("VELUM FORGE · BUILT-IN 3D ASSET STUDIO"),
                    )
                    .child(
                        Button::new("forge-open-dashboard")
                            .primary()
                            .xsmall()
                            .label("Live Dashboard")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.forge_menu_open = false;
                                this.show_view(ViewKind::Forge, cx);
                            })),
                    )
                    .child(
                        Button::new("forge-sync-skills")
                            .ghost()
                            .xsmall()
                            .label("Sync Skills")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let Some(app) = this.app_handle() else {
                                    return;
                                };
                                let ws = this.workspace_path();
                                this.run_forge_op(
                                    "Sync Forge Skills",
                                    Box::new(move || {
                                        crate::backend::forge_sync_skills(&app, &ws).map(|v| {
                                            v["message"]
                                                .as_str()
                                                .unwrap_or("Synced Velum Forge skills.")
                                                .to_owned()
                                        })
                                    }),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("forge-menu-close")
                            .ghost()
                            .xsmall()
                            .icon(KitIcon::X)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.forge_menu_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .child(status_summary),
            )
            // Quick Scaffold New 3D Asset
            .child(
                v_flex()
                    .p_2()
                    .gap_1p5()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .radius_control()
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .bg(c::bg())
                                    .px_1p5()
                                    .child(Textarea::new(&self.forge_name_input).appearance(false)),
                            )
                            .child(
                                Button::new("forge-new-btn")
                                    .primary()
                                    .xsmall()
                                    .label("Scaffold")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let name = this
                                            .forge_name_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .to_string();
                                        if name.is_empty() {
                                            this.forge_notice =
                                                Some(("Enter a 3D asset name first.".into(), true));
                                            cx.notify();
                                            return;
                                        }
                                        let ws = this.workspace_path();
                                        let kind = this.forge_kind;
                                        let tier = this.forge_tier;
                                        this.forge_name_input
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this.run_forge_op(
                                            "Scaffold 3D Asset",
                                            Box::new(move || {
                                                crate::backend::forge_new_asset(
                                                    &ws, kind, &name, tier,
                                                )
                                                .map(|_| {
                                                    format!(
                                                        "Scaffolded {kind} '{name}' ({tier} tier)."
                                                    )
                                                })
                                            }),
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .child(kind_chip("fk-prop", "Prop", "prop"))
                            .child(kind_chip("fk-bld", "Building", "building"))
                            .child(kind_chip("fk-veh", "Vehicle", "vehicle"))
                            .child(kind_chip("fk-org", "Organic", "organic"))
                            .child(kind_chip("fk-cad", "CAD", "cad")),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .child(tier_chip("ft-low", "Low", "low"))
                            .child(tier_chip("ft-std", "Standard", "standard"))
                            .child(tier_chip("ft-hi", "High", "high"))
                            .child(tier_chip("ft-ult", "Ultra", "ultra")),
                    ),
            );

        if let Some(rep) = &report {
            if !rep.assets.is_empty() {
                let mut list = v_flex()
                    .id("forge-assets-scroll")
                    .max_h(px(230.))
                    .overflow_y_scroll()
                    .gap_1();
                for (ix, asset) in rep.assets.iter().take(12).enumerate() {
                    let build_path = asset.build_script.clone();
                    let bake_path = asset.bake_script.clone();
                    let open_path = asset
                        .model_preview_path
                        .clone()
                        .or_else(|| asset.build_script.clone());
                    let ws_qa = self.workspace_path();
                    let ws_bake = self.workspace_path();
                    list = list.child(
                        h_flex()
                            .px_2()
                            .py_1p5()
                            .gap_1p5()
                            .items_center()
                            .radius_control()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::border())
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_label()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .truncate()
                                            .child(asset.name.clone()),
                                    )
                                    .child(
                                        div().text_caption().text_color(c::text_subtle()).child(
                                            format!(
                                                "{} · {} · {} renders",
                                                asset.kind, asset.detail_tier, asset.render_count
                                            ),
                                        ),
                                    ),
                            )
                            .when_some(build_path, |row, script| {
                                row.child(
                                    Button::new(("fg-qa", ix))
                                        .ghost()
                                        .xsmall()
                                        .label("QA")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let ws = ws_qa.clone();
                                            let sc = script.clone();
                                            this.run_forge_op(
                                                "10-View QA",
                                                Box::new(move || {
                                                    crate::backend::forge_run_qa(&ws, &sc)
                                                        .map(|_| "10-View QA completed.".into())
                                                }),
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .when_some(bake_path, |row, script| {
                                row.child(
                                    Button::new(("fg-bake", ix))
                                        .ghost()
                                        .xsmall()
                                        .label("Bake")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let ws = ws_bake.clone();
                                            let sc = script.clone();
                                            this.run_forge_op(
                                                "2K Cycles PBR Bake",
                                                Box::new(move || {
                                                    crate::backend::forge_run_bake(&ws, &sc).map(
                                                        |_| "2K Cycles PBR Bake finished.".into(),
                                                    )
                                                }),
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .when_some(open_path, |row, p| {
                                row.child(
                                    Button::new(("fg-open", ix))
                                        .ghost()
                                        .xsmall()
                                        .label("Open")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.forge_menu_open = false;
                                            this.open_in_editor(
                                                std::path::PathBuf::from(&p),
                                                None,
                                                None,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            }),
                    );
                }
                card = card.child(list);
            }
        }

        if let Some((msg, is_err)) = self.forge_notice.clone() {
            card = card.child(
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
            );
        }

        div()
            .absolute()
            .inset_0()
            .pt(px(38.))
            .pl(px(310.))
            .flex()
            .items_start()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_all_overlays(window, cx)),
            )
            .child(card)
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
