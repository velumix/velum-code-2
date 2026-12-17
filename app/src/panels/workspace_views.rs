//! Kanban board and Memory vault panels, plus board/bots/memory loaders.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    text::TextView,
    v_flex, Disableable as _, IconName, Sizable as _, StyledExt as _,
};

use super::{excerpt, COLUMNS};
use crate::backend::{self, KanbanRequest, MemoryRequest};
use crate::hud::{HudChamfer as _, HudMaterial};
use crate::ui::UiStyled as _;
use crate::workspace::ToastKind;
use crate::{markdown_style, palette as c, Entry, Workspace, MONO};

impl Workspace {
    pub(crate) fn load_board(&mut self, cx: &mut Context<Self>) {
        self.kanban_apply(KanbanRequest::Load {}, cx);
    }

    /// Runs a board request on a worker thread and stores the result.
    fn kanban_apply(&mut self, request: KanbanRequest, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::kanban(&app, &workspace, request));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(board) => {
                        this.board = Some(board);
                        this.panel_error = None;
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds the typed title as a backlog card.
    pub(crate) fn kanban_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.card_title.read(cx).value().trim().to_string();
        if title.is_empty() {
            return;
        }
        self.card_title
            .update(cx, |state, cx| state.set_value("", window, cx));
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::kanban_create(&app, &workspace, &title));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(board) => {
                        this.board = Some(board);
                        this.panel_error = None;
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Moves a card one column left (`delta` -1) or right (+1).
    fn kanban_move(&mut self, card_id: String, delta: i32, cx: &mut Context<Self>) {
        let Some(board) = &self.board else {
            return;
        };
        let Some(card) = board.cards.iter().find(|card| card.id == card_id) else {
            return;
        };
        let Some(index) = COLUMNS.iter().position(|(id, _)| *id == card.column) else {
            return;
        };
        let target = index as i32 + delta;
        if !(0..COLUMNS.len() as i32).contains(&target) {
            return;
        }
        self.kanban_apply(
            KanbanRequest::Move {
                revision: board.revision,
                id: card_id,
                column: COLUMNS[target as usize].0.into(),
                before: None,
            },
            cx,
        );
    }

    /// Sends a card to the board's trash.
    fn kanban_delete(&mut self, card_id: String, cx: &mut Context<Self>) {
        let Some(board) = &self.board else {
            return;
        };
        self.kanban_apply(
            KanbanRequest::Delete {
                revision: board.revision,
                id: card_id,
            },
            cx,
        );
    }

    pub(crate) fn load_bots(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots(&app));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(view) => {
                        this.bots_view = Some(view);
                        this.panel_error = None;
                        this.on_bots_loaded(cx);
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn load_memory(&mut self, cx: &mut Context<Self>) {
        let query = self.memory_query.read(cx).value().trim().to_string();
        self.memory_apply(MemoryRequest::List { query }, cx);
    }

    /// Runs a memory request on a worker thread and stores the result.
    fn memory_apply(&mut self, request: MemoryRequest, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::memory(&app, &workspace, request));
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(view) => {
                        this.memory_view = Some(view);
                        this.panel_error = None;
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves the note drafted at the bottom of the Memory panel.
    fn memory_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.memory_title.read(cx).value().trim().to_string();
        let body = self.memory_body.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.panel_error = Some("Give the new note a title first.".into());
            cx.notify();
            return;
        }
        self.memory_title
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.memory_body
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.memory_apply(
            MemoryRequest::Save {
                id: None,
                revision: None,
                title,
                body,
                tags: Vec::new(),
                scope: Default::default(),
                status: Default::default(),
                pinned: false,
            },
            cx,
        );
    }

    /// Deletes the expanded note.
    fn memory_delete(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_note.clone() else {
            return;
        };
        let Some(note) = self
            .memory_view
            .as_ref()
            .and_then(|view| view.notes.iter().find(|note| note.meta.id == id))
        else {
            return;
        };
        let request = MemoryRequest::Delete {
            id: note.meta.id.clone(),
            revision: note.revision.clone(),
        };
        self.selected_note = None;
        self.memory_apply(request, cx);
    }

    /// The workspace's kanban board with move/delete/add.
    pub(crate) fn kanban_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let columns: AnyElement = match &self.board {
            None => div()
                .p_4()
                .text_body()
                .text_color(c::text_muted())
                .child("Loading board…")
                .into_any_element(),
            Some(board) => {
                let titles: std::collections::HashMap<&str, &str> = board
                    .cards
                    .iter()
                    .map(|card| (card.id.as_str(), card.title.as_str()))
                    .collect();
                let done: std::collections::HashSet<&str> = board
                    .cards
                    .iter()
                    .filter(|card| card.column == "done")
                    .map(|card| card.id.as_str())
                    .collect();
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .px_3()
                    .pb_3()
                    .children(COLUMNS.iter().enumerate().map(|(col_ix, (column, label))| {
                        let cards: Vec<(usize, crate::backend::KanbanCard)> = board
                            .cards
                            .iter()
                            .enumerate()
                            .filter(|(_, card)| card.column == *column)
                            .map(|(pos, card)| (pos, card.clone()))
                            .collect();
                        let count = cards.len();
                        let col_accent = match col_ix {
                            0 => c::accent(),
                            1 => c::yellow(),
                            2 => c::purple(),
                            _ => c::green(),
                        };
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .chamfer_panel()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(HudMaterial::panel(c::surface(), col_accent, 0.45, 0.65))
                            .child(
                                h_flex()
                                    .px_2p5()
                                    .py_2()
                                    .gap_1p5()
                                    .items_center()
                                    .border_b_1()
                                    .border_color(c::border().opacity(0.6))
                                    .text_meta()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(div().w(px(3.)).h(px(12.)).flex_none().bg(col_accent))
                                    .child(div().flex_1().child(*label))
                                    .child(crate::hud::hud_badge(
                                        ("kanban-cnt", col_ix),
                                        count.to_string(),
                                        col_accent,
                                        false,
                                    )),
                            )
                            .child(
                                v_flex()
                                    .id(("kanban-col", col_ix))
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_1p5()
                                    .gap_1p5()
                                    .children(cards.into_iter().map(|(pos, card)| {
                                        self.kanban_card(pos, col_ix, card, &titles, &done, cx)
                                    })),
                            )
                            .into_any_element()
                    }))
                    .into_any_element()
            }
        };
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .flex_none()
                    .child(
                        div()
                            .flex_1()
                            .radius_control()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .px_1()
                            .child(Textarea::new(&self.card_title).appearance(false)),
                    )
                    .child(
                        Button::new("kanban-add")
                            .primary()
                            .small()
                            .icon(IconName::Plus)
                            .label("Add card")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.kanban_add(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("kanban-refresh")
                            .small()
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.load_board(cx))),
                    ),
            )
            .child(columns)
            .into_any_element();
        self.panel_frame("Kanban", content, cx)
    }

    /// One board card with its move and delete buttons.
    fn kanban_card(
        &self,
        pos: usize,
        col_ix: usize,
        card: crate::backend::KanbanCard,
        titles: &std::collections::HashMap<&str, &str>,
        done: &std::collections::HashSet<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let blockers: Vec<String> = card
            .dependencies
            .iter()
            .filter(|id| !done.contains(id.as_str()))
            .map(|id| {
                titles
                    .get(id.as_str())
                    .unwrap_or(&"Deleted prerequisite")
                    .to_string()
            })
            .collect();
        let priority_color = match card.priority.as_str() {
            "high" => c::red(),
            "low" => c::text_subtle(),
            _ => c::yellow(),
        };
        let id_left = card.id.clone();
        let id_right = card.id.clone();
        let id_delete = card.id.clone();
        v_flex()
            .radius_control()
            .border_1()
            .border_color(c::border())
            .bg(c::bg())
            .p_2()
            .gap_1()
            .child(
                div()
                    .text_meta()
                    .text_color(c::text())
                    .child(card.title.clone()),
            )
            .when(!card.description.trim().is_empty(), |d| {
                d.child(
                    div()
                        .text_meta()
                        .text_color(c::text_muted())
                        .child(excerpt(&card.description, 140)),
                )
            })
            .when(!blockers.is_empty(), |d| {
                d.child(
                    div()
                        .text_meta()
                        .text_color(c::yellow())
                        .child(format!("Waiting on: {}", blockers.join(", "))),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .text_meta()
                    .child(
                        div()
                            .text_color(priority_color)
                            .child(card.priority.clone()),
                    )
                    .when_some(card.due_date.clone(), |d, due| {
                        d.child(
                            div()
                                .text_color(c::text_subtle())
                                .child(format!("due {due}")),
                        )
                    })
                    .child(div().flex_1())
                    .when(col_ix > 0, |d| {
                        d.child(
                            Button::new(("kb-left", pos))
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronLeft)
                                .tooltip("Move left")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.kanban_move(id_left.clone(), -1, cx)
                                })),
                        )
                    })
                    .when(col_ix + 1 < COLUMNS.len(), |d| {
                        d.child(
                            Button::new(("kb-right", pos))
                                .ghost()
                                .xsmall()
                                .icon(IconName::ChevronRight)
                                .tooltip("Move right")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.kanban_move(id_right.clone(), 1, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(("kb-delete", pos))
                            .ghost()
                            .xsmall()
                            .label("Delete")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.kanban_delete(id_delete.clone(), cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Vault notes for the workspace: search, expand, add, delete.
    pub(crate) fn memory_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let md_style = markdown_style(cx);
        let note_count = self.memory_view.as_ref().map_or(0, |v| v.notes.len());
        let list: AnyElement = match &self.memory_view {
            None => div()
                .p_3()
                .radius_control()
                .border_1()
                .border_color(c::border())
                .bg(c::surface())
                .text_body()
                .text_color(c::text_muted())
                .child("Loading memory…")
                .into_any_element(),
            Some(view) if view.notes.is_empty() => div()
                .p_3()
                .radius_control()
                .border_1()
                .border_color(c::border())
                .bg(c::surface())
                .text_body()
                .text_color(c::text_muted())
                .child("No notes match. Add the first one below.")
                .into_any_element(),
            Some(view) => v_flex()
                .id("memory-list")
                .gap_2()
                .children(view.notes.iter().enumerate().map(|(ix, note)| {
                    let note_id = note.meta.id.clone();
                    let expanded = self.selected_note.as_deref() == Some(note.meta.id.as_str());
                    let meta = format!(
                        "{:?} · {:?}{}{}",
                        note.meta.scope,
                        note.meta.status,
                        if note.meta.pinned { " · pinned" } else { "" },
                        if note.meta.tags.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", note.meta.tags.join(", "))
                        }
                    );
                    let note_accent = if note.meta.pinned {
                        c::yellow()
                    } else if expanded {
                        c::accent()
                    } else {
                        c::green()
                    };
                    let mut row = v_flex()
                        .id(("note", ix))
                        .chamfer_tile()
                        .border_1()
                        .border_color(if expanded {
                            note_accent.opacity(0.75)
                        } else {
                            c::border_strong()
                        })
                        .bg(HudMaterial::tile(
                            c::surface(),
                            note_accent,
                            if expanded { 0.45 } else { 0.0 },
                            0.0,
                        ))
                        .p_3()
                        .pl(px(14.))
                        .gap_1()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_note =
                                if this.selected_note.as_deref() == Some(note_id.as_str()) {
                                    None
                                } else {
                                    Some(note_id.clone())
                                };
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_body()
                                .font_semibold()
                                .child(note.meta.title.clone()),
                        )
                        .child(div().text_meta().text_color(c::text_subtle()).child(meta));
                    if expanded {
                        row = row
                            .child(
                                div().text_body().child(
                                    TextView::markdown(("note-body", ix), note.body.clone())
                                        .style(md_style.clone())
                                        .selectable(true),
                                ),
                            )
                            .child(
                                h_flex().child(div().flex_1()).child(
                                    Button::new("note-delete")
                                        .small()
                                        .label("Delete note")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.memory_delete(cx)),
                                        ),
                                ),
                            );
                    } else if !note.body.trim().is_empty() {
                        row = row.child(
                            div()
                                .text_meta()
                                .text_color(c::text_muted())
                                .child(excerpt(&note.body, 180)),
                        );
                    }
                    row.into_any_element()
                }))
                .into_any_element(),
        };
        let settings_line = match &self.memory_view {
            Some(view) => format!(
                "Vault: {} · memory {} · capture {:?} · budget {} bytes",
                view.root,
                if view.settings.enabled { "on" } else { "off" },
                view.settings.capture,
                view.settings.budget_bytes
            ),
            None => "Vault loading…".into(),
        };
        let profile_card = self.app_handle().map(|app| {
            let snap = backend::profile_memory_snapshot(&app);
            let user_chars: usize = if snap.user.is_empty() {
                0
            } else {
                snap.user.join("\n§\n").chars().count()
            };
            let mem_chars: usize = if snap.memory.is_empty() {
                0
            } else {
                snap.memory.join("\n§\n").chars().count()
            };
            let render_list = |prefix: &'static str,
                               title: String,
                               target: backend::ProfileMemoryTarget,
                               items: Vec<String>| {
                v_flex()
                    .flex_1()
                    .min_w(px(220.))
                    .p_2p5()
                    .gap_1p5()
                    .radius_control()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_meta()
                            .font_semibold()
                            .text_color(c::text())
                            .child(title),
                    )
                    .child(if items.is_empty() {
                        div()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .child("Empty — add a concise durable fact below or let the agent save via `memory_manage`.")
                            .into_any_element()
                    } else {
                        v_flex()
                            .gap_1()
                            .children(items.into_iter().enumerate().map(|(ix, entry)| {
                                let entry_del = entry.clone();
                                h_flex()
                                    .px_2()
                                    .py_1()
                                    .gap_1p5()
                                    .items_center()
                                    .radius_control()
                                    .bg(c::surface())
                                    .border_1()
                                    .border_color(c::border())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_caption()
                                            .text_color(c::text_muted())
                                            .child(entry),
                                    )
                                    .child(
                                        Button::new((prefix, ix))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(app) = this.app_handle() {
                                                    let _ = backend::profile_memory_apply(
                                                        &app,
                                                        target,
                                                        &[backend::ProfileMemoryOp {
                                                            action: "remove".into(),
                                                            content: None,
                                                            old_text: Some(entry_del.clone()),
                                                        }],
                                                    );
                                                    cx.notify();
                                                }
                                            })),
                                    )
                            }))
                            .into_any_element()
                    })
            };

            v_flex()
                .p_3()
                .gap_2()
                .flex_none()
                .chamfer_panel()
                .bg(HudMaterial::panel(c::surface(), c::purple(), 0.34, 0.75))
                .border_1()
                .border_color(c::border_strong())
                .child(
                    div()
                        .text_label()
                        .font_semibold()
                        .text_color(c::text())
                        .child("Always-On Durable Profile Memory (Hermes-style compact injection)"),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .items_start()
                        .child(render_list(
                            "pm-u-del",
                            format!("User Profile ({user_chars}/1500 chars)"),
                            backend::ProfileMemoryTarget::User,
                            snap.user,
                        ))
                        .child(render_list(
                            "pm-m-del",
                            format!("Durable Notes ({mem_chars}/2500 chars)"),
                            backend::ProfileMemoryTarget::Memory,
                            snap.memory,
                        )),
                )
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
                                .child(Textarea::new(&self.profile_mem_input).appearance(false)),
                        )
                        .child(
                            Button::new("pm-add-user")
                                .xsmall()
                                .primary()
                                .label("+ User")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let val = this.profile_mem_input.read(cx).value().trim().to_string();
                                    if val.is_empty() {
                                        return;
                                    }
                                    if let Some(app) = this.app_handle() {
                                        match backend::profile_memory_apply(
                                            &app,
                                            backend::ProfileMemoryTarget::User,
                                            &[backend::ProfileMemoryOp {
                                                action: "add".into(),
                                                content: Some(val),
                                                old_text: None,
                                            }],
                                        ) {
                                            Ok(_) => {
                                                this.profile_mem_input.update(cx, |s, cx| s.set_value("", window, cx));
                                                this.panel_error = None;
                                            }
                                            Err(e) => this.panel_error = Some(e),
                                        }
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new("pm-add-mem")
                                .xsmall()
                                .label("+ Note")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let val = this.profile_mem_input.read(cx).value().trim().to_string();
                                    if val.is_empty() {
                                        return;
                                    }
                                    if let Some(app) = this.app_handle() {
                                        match backend::profile_memory_apply(
                                            &app,
                                            backend::ProfileMemoryTarget::Memory,
                                            &[backend::ProfileMemoryOp {
                                                action: "add".into(),
                                                content: Some(val),
                                                old_text: None,
                                            }],
                                        ) {
                                            Ok(_) => {
                                                this.profile_mem_input.update(cx, |s, cx| s.set_value("", window, cx));
                                                this.panel_error = None;
                                            }
                                            Err(e) => this.panel_error = Some(e),
                                        }
                                        cx.notify();
                                    }
                                })),
                        ),
                )
        });
        let self_improve_card = self.app_handle().map(|app| {
            let si = backend::self_improve_snapshot(&app);
            let cfg_enabled = si.config.clone();
            let cfg_nudge = si.config.clone();
            let cfg_bg = si.config.clone();
            let reflecting = !si.reflecting_sessions.is_empty();
            let toggle_chip = |id: &'static str,
                               label: &'static str,
                               on: bool,
                               next_cfg: backend::SelfImproveConfig| {
                let btn = Button::new(id)
                    .xsmall()
                    .label(format!("{label}: {}", if on { "On" } else { "Off" }));
                let btn = if on { btn.primary() } else { btn.ghost() };
                btn.on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(app) = this.app_handle() {
                        let _ = backend::self_improve_update_config(&app, next_cfg.clone());
                        cx.notify();
                    }
                }))
            };
            let mut c_en = cfg_enabled;
            c_en.enabled = !c_en.enabled;
            let mut c_nu = cfg_nudge;
            c_nu.auto_nudge = !c_nu.auto_nudge;
            let mut c_bg = cfg_bg;
            c_bg.auto_background_reflect = !c_bg.auto_background_reflect;

            v_flex()
                .p_3()
                .gap_2()
                .flex_none()
                .chamfer_panel()
                .bg(HudMaterial::panel(
                    c::surface(),
                    if reflecting { c::accent() } else { c::green() },
                    0.34,
                    0.75,
                ))
                .border_1()
                .border_color(if reflecting {
                    c::accent()
                } else {
                    c::border_strong()
                })
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            v_flex()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_label()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .child(format!(
                                            "Closed-Loop Self-Improvement · {} skills evolved · {} memories · {} reflections",
                                            si.stats.skills_created + si.stats.skills_patched,
                                            si.stats.memories_updated,
                                            si.stats.reflections_run
                                        )),
                                )
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(c::text_subtle())
                                        .child("Hermes-style learning loop: injects skill/memory rules, nudges after complex turns, and runs an isolated Curator pass to distill skills & profile memory."),
                                ),
                        )
                        .child(
                            Button::new("si-reflect-now")
                                .primary()
                                .xsmall()
                                .disabled(reflecting)
                                .label(if reflecting {
                                    "Reflecting…"
                                } else {
                                    "Reflect & Learn"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let Some(app) = this.app_handle() else {
                                        return;
                                    };
                                    let Some(thread) = this.threads.get(this.active) else {
                                        this.panel_error = Some("No active chat thread to reflect on.".into());
                                        cx.notify();
                                        return;
                                    };
                                    let mut excerpt = String::new();
                                    for entry in thread.entries.iter().rev().take(16).rev() {
                                        match entry {
                                            Entry::User(t) => {
                                                excerpt.push_str("USER:\n");
                                                excerpt.push_str(t.as_ref());
                                                excerpt.push_str("\n\n");
                                            }
                                            Entry::Assistant(t) => {
                                                excerpt.push_str("ASSISTANT:\n");
                                                excerpt.push_str(t.as_ref());
                                                excerpt.push_str("\n\n");
                                            }
                                            _ => {}
                                        }
                                    }
                                    let sid = thread
                                        .session
                                        .clone()
                                        .unwrap_or_else(|| format!("thread-{}", this.active));
                                    let ws = thread.workspace.clone();
                                    let prov = thread.provider;
                                    let model = (!thread.options.model.trim().is_empty())
                                        .then(|| thread.options.model.clone());
                                    match backend::self_improve_reflect_now(
                                        &app, sid, ws, prov, model, excerpt,
                                    ) {
                                        Ok(_) => {
                                            this.panel_error = None;
                                            this.toast(
                                                "Self-improvement Curator started in background.",
                                                ToastKind::Success,
                                                cx,
                                            );
                                        }
                                        Err(e) => {
                                            this.panel_error = Some(e);
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1p5()
                        .items_center()
                        .child(toggle_chip("si-en", "Learning Loop", si.config.enabled, c_en))
                        .child(toggle_chip("si-nu", "Auto-Nudge", si.config.auto_nudge, c_nu))
                        .child(toggle_chip(
                            "si-bg",
                            "Background Auto-Reflect",
                            si.config.auto_background_reflect,
                            c_bg,
                        ))
                        .when(si.pending_nudges > 0, |row| {
                            row.child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::accent())
                                    .text_caption()
                                    .text_color(c::accent())
                                    .child(format!("{} nudge queued for next turn", si.pending_nudges)),
                            )
                        }),
                )
                .when(!si.events.is_empty(), |card| {
                    card.child(
                        v_flex()
                            .gap_1()
                            .pt_1()
                            .border_t_1()
                            .border_color(c::border())
                            .children(si.events.iter().take(4).map(|ev| {
                                h_flex()
                                    .gap_2()
                                    .text_caption()
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_color(match ev.kind.as_str() {
                                                "skill_created" | "skill_patched" | "skill_file" => c::green(),
                                                "memory_updated" => c::accent(),
                                                "reflection_failed" => c::red(),
                                                _ => c::text_subtle(),
                                            })
                                            .child(format!("[{}]", ev.kind)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_color(c::text_muted())
                                            .child(ev.summary.clone()),
                                    )
                            })),
                    )
                })
        });
        let new_note_card = v_flex()
            .flex_none()
            .chamfer_panel()
            .border_1()
            .border_color(c::border_strong())
            .bg(c::surface())
            .p_3()
            .gap_2()
            .child(
                div()
                    .text_meta()
                    .font_semibold()
                    .text_color(c::text_muted())
                    .child("NEW NOTE"),
            )
            .child(
                div()
                    .radius_control()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::bg())
                    .px_1()
                    .child(Textarea::new(&self.memory_title).appearance(false)),
            )
            .child(
                div()
                    .radius_control()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::bg())
                    .px_1()
                    .child(Textarea::new(&self.memory_body).appearance(false)),
            )
            .child(
                h_flex().child(div().flex_1()).child(
                    Button::new("memory-save")
                        .primary()
                        .small()
                        .label("Save note")
                        .on_click(cx.listener(|this, _, window, cx| this.memory_save(window, cx))),
                ),
            );

        let content = v_flex()
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(c::border())
                    .bg(c::panel())
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(180.))
                                    .radius_control()
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .bg(c::surface())
                                    .px_1()
                                    .child(Textarea::new(&self.memory_query).appearance(false)),
                            )
                            .child(
                                Button::new("memory-search")
                                    .primary()
                                    .small()
                                    .icon(IconName::Search)
                                    .label("Search")
                                    .on_click(cx.listener(|this, _, _, cx| this.load_memory(cx))),
                            )
                            .child(
                                Button::new("memory-open-vault")
                                    .small()
                                    .label("Open vault")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(app) = this.app_handle() {
                                            if let Err(error) = backend::memory_open(&app) {
                                                this.panel_error = Some(error);
                                                cx.notify();
                                            }
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .truncate()
                            .child(settings_line),
                    ),
            )
            .child(
                v_flex()
                    .id("memory-panel-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .gap_3()
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_meta()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child(format!("VAULT NOTES ({note_count})")),
                            )
                            .child(list),
                    )
                    .child(new_note_card)
                    .when_some(profile_card, |el, card| el.child(card))
                    .when_some(self_improve_card, |el, card| el.child(card)),
            )
            .into_any_element();
        self.panel_frame("Memory", content, cx)
    }
}
