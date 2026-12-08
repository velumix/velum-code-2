//! Kanban board, Bots directory, and Memory vault panels.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    text::TextView,
    v_flex, IconName, Sizable as _, StyledExt as _,
};

use super::{bot_color, excerpt, COLUMNS};
use crate::backend::{self, KanbanRequest, MemoryRequest};
use crate::{markdown_style, palette as c, Workspace};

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
                    }
                    Err(error) => this.panel_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts a conversation as one of the bots.
    fn bot_chat(&mut self, bot_id: String, cx: &mut Context<Self>) {
        let Some(profile) = self
            .bots_view
            .as_ref()
            .and_then(|view| view.profiles.iter().find(|p| p.id == bot_id).cloned())
        else {
            return;
        };
        if !profile.enabled {
            self.panel_error = Some(format!(
                "{} is disabled. Enable it in the WebView Bots panel first.",
                profile.name
            ));
            cx.notify();
            return;
        }
        self.pending_bot = Some(profile);
        self.new_thread(cx);
    }

    /// Opens a bot's profile folder or memory vault in Explorer.
    fn bot_open(&mut self, bot_id: String, memory: bool, cx: &mut Context<Self>) {
        if let Some(app) = self.app_handle() {
            if let Err(error) = backend::bots_open(&app, &bot_id, memory) {
                self.panel_error = Some(error);
                cx.notify();
            }
        }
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
                .text_sm()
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
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .rounded_lg()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .child(
                                h_flex()
                                    .px_2()
                                    .py_1p5()
                                    .gap_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child(div().flex_1().child(*label))
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded_full()
                                            .bg(c::element())
                                            .child(count.to_string()),
                                    ),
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
                            .rounded_md()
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
            "low" => c::text_placeholder(),
            _ => c::yellow(),
        };
        let id_left = card.id.clone();
        let id_right = card.id.clone();
        let id_delete = card.id.clone();
        v_flex()
            .rounded_md()
            .border_1()
            .border_color(c::border())
            .bg(c::bg())
            .p_2()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(c::text())
                    .child(card.title.clone()),
            )
            .when(!card.description.trim().is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(c::text_muted())
                        .child(excerpt(&card.description, 140)),
                )
            })
            .when(!blockers.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(c::yellow())
                        .child(format!("Waiting on: {}", blockers.join(", "))),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .child(
                        div()
                            .text_color(priority_color)
                            .child(card.priority.clone()),
                    )
                    .when_some(card.due_date.clone(), |d, due| {
                        d.child(
                            div()
                                .text_color(c::text_placeholder())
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

    /// Bot profiles with "New chat" and folder shortcuts.
    pub(crate) fn bots_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let list: AnyElement = match &self.bots_view {
            None => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("Loading bots…")
                .into_any_element(),
            Some(view) if view.profiles.is_empty() => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("No bots yet. Create one in the WebView Bots panel.")
                .into_any_element(),
            Some(view) => v_flex()
                .id("bots-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .gap_2()
                .children(view.profiles.iter().enumerate().map(|(ix, bot)| {
                    let chat_id = bot.id.clone();
                    let files_id = bot.id.clone();
                    let vault_id = bot.id.clone();
                    let model = if bot.options.model.is_empty() {
                        "Default model".into()
                    } else {
                        bot.options.model.clone()
                    };
                    let meta = format!(
                        "{} · {} · {}",
                        bot.provider.label(),
                        model,
                        if bot.enabled { "enabled" } else { "disabled" }
                    );
                    h_flex()
                        .gap_3()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(c::border())
                        .bg(c::surface())
                        .child(
                            div()
                                .size(px(34.))
                                .rounded_full()
                                .bg(bot_color(&bot.color))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .child(bot.avatar.clone()),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(div().text_sm().font_semibold().child(bot.name.clone()))
                                .when(!bot.role.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(c::text_muted())
                                            .child(bot.role.clone()),
                                    )
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(meta),
                                ),
                        )
                        .child(
                            Button::new(("bot-chat", ix))
                                .primary()
                                .small()
                                .label("New chat")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.bot_chat(chat_id.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new(("bot-files", ix))
                                .small()
                                .label("Files")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.bot_open(files_id.clone(), false, cx)
                                })),
                        )
                        .child(
                            Button::new(("bot-vault", ix))
                                .small()
                                .label("Memory")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.bot_open(vault_id.clone(), true, cx)
                                })),
                        )
                        .into_any_element()
                }))
                .into_any_element(),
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
                    .child(div().flex_1().text_xs().text_color(c::text_muted()).child("Starting a chat runs the conversation as that bot, on its own provider and model."))
                    .child(
                        Button::new("bots-refresh")
                            .small()
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.load_bots(cx))),
                    ),
            )
            .child(list)
            .into_any_element();
        self.panel_frame("Bots", content, cx)
    }

    /// Vault notes for the workspace: search, expand, add, delete.
    pub(crate) fn memory_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let md_style = markdown_style(cx);
        let list: AnyElement = match &self.memory_view {
            None => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("Loading memory…")
                .into_any_element(),
            Some(view) if view.notes.is_empty() => div()
                .p_4()
                .text_sm()
                .text_color(c::text_muted())
                .child("No notes match. Add the first one below.")
                .into_any_element(),
            Some(view) => v_flex()
                .id("memory-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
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
                    let mut row = v_flex()
                        .id(("note", ix))
                        .rounded_lg()
                        .border_1()
                        .border_color(if expanded {
                            c::border_strong()
                        } else {
                            c::border()
                        })
                        .bg(c::surface())
                        .p_3()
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
                                .text_sm()
                                .font_semibold()
                                .child(note.meta.title.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child(meta),
                        );
                    if expanded {
                        row = row
                            .child(
                                div().text_sm().child(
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
                                .text_xs()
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
                            .rounded_md()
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
                    .px_3()
                    .text_xs()
                    .text_color(c::text_placeholder())
                    .child(settings_line),
            )
            .child(list)
            .child(
                v_flex()
                    .flex_none()
                    .border_t_1()
                    .border_color(c::border())
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child("NEW NOTE"),
                    )
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .px_1()
                            .child(Textarea::new(&self.memory_title).appearance(false)),
                    )
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .px_1()
                            .child(Textarea::new(&self.memory_body).appearance(false)),
                    )
                    .child(
                        h_flex().child(div().flex_1()).child(
                            Button::new("memory-save")
                                .primary()
                                .small()
                                .label("Save note")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.memory_save(window, cx)),
                                ),
                        ),
                    ),
            )
            .into_any_element();
        self.panel_frame("Memory", content, cx)
    }
}
