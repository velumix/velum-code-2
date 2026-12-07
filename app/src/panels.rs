//! Sidebar panels (Kanban, Bots, Memory, Settings) and the command palette
//! and notifications overlays. Data comes from the same backend stores the
//! WebView app uses; every load and mutation runs on a worker thread.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    text::TextView,
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use gpui_kit_assets::IconName as KitIcon;

use crate::backend::{self, KanbanRequest, MemoryRequest, Provider};
use crate::{markdown_style, palette as c, ViewKind, Workspace, CONTENT_WIDTH};

/// Board columns in display order, with the WebView board's labels.
const COLUMNS: [(&str, &str); 4] = [
    ("backlog", "Backlog"),
    ("progress", "In Progress"),
    ("review", "Review"),
    ("done", "Done"),
];

/// One runnable command-palette row.
#[derive(Clone)]
enum PaletteItem {
    NewThread,
    Show(ViewKind),
    ToggleSidebar,
    Stop,
    CloseThread,
    AddContext,
    OpenTerminal,
    Thread(usize),
    History(String),
    Provider(Provider),
}

/// First `n` characters of a card/note body, for previews.
fn excerpt(text: &str, n: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(n) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// Last path segment of a workspace folder.
fn folder_name(path: &str) -> String {
    path.trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Parses a bot profile's `#rrggbb` color, falling back to the accent.
fn bot_color(color: &str) -> Hsla {
    let hex = color.trim_start_matches('#');
    u32::from_str_radix(hex, 16)
        .map(|value| rgb(value).into())
        .unwrap_or_else(|_| c::accent())
}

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

    /// Shows a view without the nav-row toggle behavior (palette actions).
    pub(crate) fn show_view(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        if self.view != kind {
            self.view = kind;
            self.panel_error = None;
            match kind {
                ViewKind::Kanban => self.load_board(cx),
                ViewKind::Bots => self.load_bots(cx),
                ViewKind::Memory => self.load_memory(cx),
                ViewKind::Chat | ViewKind::Settings => {}
            }
        }
        cx.notify();
    }

    /// Palette rows matching the query, best categories first.
    fn palette_items(&self, cx: &App) -> Vec<(String, String, PaletteItem)> {
        let query = self
            .palette_query
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let mut items: Vec<(String, String, PaletteItem)> = Vec::new();
        let mut push = |label: String, hint: &str, item: PaletteItem| {
            if query.is_empty() || label.to_ascii_lowercase().contains(&query) {
                items.push((label, hint.into(), item));
            }
        };
        push("New thread".into(), "Command", PaletteItem::NewThread);
        push(
            "Open Kanban board".into(),
            "Command",
            PaletteItem::Show(ViewKind::Kanban),
        );
        push(
            "Open Bots".into(),
            "Command",
            PaletteItem::Show(ViewKind::Bots),
        );
        push(
            "Open Memory".into(),
            "Command",
            PaletteItem::Show(ViewKind::Memory),
        );
        push(
            "Open Settings".into(),
            "Command",
            PaletteItem::Show(ViewKind::Settings),
        );
        push(
            "Back to conversation".into(),
            "Command",
            PaletteItem::Show(ViewKind::Chat),
        );
        push(
            "Toggle sidebar".into(),
            "Command",
            PaletteItem::ToggleSidebar,
        );
        push(
            "Add context files…".into(),
            "Command",
            PaletteItem::AddContext,
        );
        push(
            "Open terminal here".into(),
            "Command",
            PaletteItem::OpenTerminal,
        );
        push("Stop current turn".into(), "Command", PaletteItem::Stop);
        push(
            "Close current thread".into(),
            "Command",
            PaletteItem::CloseThread,
        );
        for provider in Provider::ALL {
            push(
                format!("New thread on {}", provider.label()),
                "Provider",
                PaletteItem::Provider(provider),
            );
        }
        for (ix, thread) in self.threads.iter().enumerate() {
            push(thread.title.to_string(), "Thread", PaletteItem::Thread(ix));
        }
        let open: std::collections::HashSet<&str> = self
            .threads
            .iter()
            .filter_map(|t| t.tab.as_deref())
            .collect();
        for saved in self
            .history
            .iter()
            .filter(|saved| !open.contains(saved.tab.as_str()))
            .take(20)
        {
            push(
                saved.title.clone(),
                "History",
                PaletteItem::History(saved.tab.clone()),
            );
        }
        items
    }

    /// Runs the first matching palette row (Enter in the palette input).
    pub(crate) fn palette_run_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = self.palette_items(cx);
        if items.is_empty() {
            return;
        }
        let (_, _, item) = items.remove(0);
        self.palette_run(item, window, cx);
    }

    fn palette_run(&mut self, item: PaletteItem, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.palette_query
            .update(cx, |state, cx| state.set_value("", window, cx));
        match item {
            PaletteItem::NewThread => self.new_thread(cx),
            PaletteItem::Show(kind) => self.show_view(kind, cx),
            PaletteItem::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                self.save_shell_preferences();
                cx.notify();
            }
            PaletteItem::Stop => self.stop(cx),
            PaletteItem::CloseThread => self.close_thread(cx),
            PaletteItem::AddContext => self.add_context(cx),
            PaletteItem::OpenTerminal => self.open_terminal(window, cx),
            PaletteItem::Thread(ix) => self.select(ix, cx),
            PaletteItem::History(tab) => self.resume(tab, cx),
            PaletteItem::Provider(provider) => self.choose_provider(provider, cx),
        }
    }

    /// Panel chrome: header with title, folder context and a way back.
    fn panel_frame(
        &self,
        title: &'static str,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .h(px(34.))
                    .px_3()
                    .gap_2()
                    .flex_none()
                    .border_b_1()
                    .border_color(c::border())
                    .child(div().text_sm().font_semibold().child(title))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(folder_name(&self.workspace_path())),
                    )
                    .child(
                        Button::new("panel-back")
                            .ghost()
                            .xsmall()
                            .icon(KitIcon::X)
                            .label("Back to chat")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show_view(ViewKind::Chat, cx)),
                            ),
                    ),
            )
            .when_some(self.panel_error.clone(), |d, error| {
                d.child(
                    div()
                        .px_3()
                        .py_1p5()
                        .text_xs()
                        .text_color(c::red())
                        .border_b_1()
                        .border_color(c::border())
                        .child(error),
                )
            })
            .child(content)
            .into_any_element()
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

    /// Shell settings, persisted in the shared preferences profile.
    pub(crate) fn settings_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let installed = |provider: Provider| {
            self.provider_list
                .as_ref()
                .and_then(|list| list.iter().find(|info| info.id == provider))
                .map(|info| info.installed)
        };
        let backend_line = match &self.backend {
            crate::Backend::Starting => "Agent backend starting…".into(),
            crate::Backend::Ready { .. } => {
                format!("Agent backend ready · {}", self.active_provider().label())
            }
            crate::Backend::Failed(error) => format!("Agent backend failed: {error}"),
        };
        let provider_rows: Vec<AnyElement> = Provider::ALL
            .into_iter()
            .enumerate()
            .map(|(ix, provider)| {
                let selected = provider == self.provider;
                let presence = match installed(provider) {
                    Some(true) => provider.command().to_owned(),
                    Some(false) => provider.missing(),
                    None => "checking…".into(),
                };
                h_flex()
                    .id(("settings-provider", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(c::element_selected()))
                    .when(!selected, |d| d.hover(|s| s.bg(c::element_hover())))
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
                    .child(div().w(px(110.)).text_sm().child(provider.label()))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(presence),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_default_provider(provider, cx)),
                    )
                    .into_any_element()
            })
            .collect();
        let section = |title: &'static str| {
            div()
                .pt_3()
                .text_xs()
                .font_semibold()
                .text_color(c::text_muted())
                .child(title)
        };
        let content = v_flex()
            .id("settings-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_1p5()
            .child(section("DEFAULT PROVIDER FOR NEW CONVERSATIONS"))
            .child(div().text_xs().text_color(c::text_placeholder()).child("Saved immediately. The open conversation keeps its provider — use the composer's provider menu to start one on another."))
            .children(provider_rows)
            .child(section("TOOL APPROVALS"))
            .child(
                h_flex()
                    .gap_2()
                    .child({
                        let button = Button::new("settings-ask").small().label("Ask before tools");
                        let button = if self.yolo { button } else { button.primary() };
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.yolo = false;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    })
                    .child({
                        let button = Button::new("settings-auto").small().label("Auto-approve tools");
                        let button = if self.yolo { button.primary() } else { button };
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.yolo = true;
                            this.save_shell_preferences();
                            cx.notify();
                        }))
                    }),
            )
            .child(section("LAYOUT"))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("settings-sidebar")
                            .small()
                            .label(if self.sidebar_open { "Sidebar shown" } else { "Sidebar hidden" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_open = !this.sidebar_open;
                                this.save_shell_preferences();
                                cx.notify();
                            })),
                    ),
            )
            .child(section("WORKSPACE"))
            .child(div().text_xs().text_color(c::text_muted()).child(self.workspace_path()))
            .child(
                div().text_xs().text_color(c::text_placeholder()).child(if self.branch.is_empty() {
                    "Not a git repository (or detached HEAD).".into()
                } else {
                    format!("Branch: {}", self.branch)
                }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("settings-open-folder")
                            .small()
                            .label("Open folder")
                            .on_click(cx.listener(|this, _, _, cx| this.open_workspace_folder(cx))),
                    )
                    .child(
                        Button::new("settings-open-terminal")
                            .small()
                            .label("Open terminal")
                            .on_click(cx.listener(|this, _, window, cx| this.open_terminal(window, cx))),
                    ),
            )
            .child(section("BACKEND"))
            .child(div().text_xs().text_color(c::text_muted()).child(backend_line))
            .child(div().text_xs().text_color(c::text_placeholder()).child("Shell settings live under settings.gpui in appearance.json, shared with the WebView app."))
            .into_any_element();
        self.panel_frame("Settings", content, cx)
    }

    /// Command palette overlay, shown above the composer while open.
    pub(crate) fn palette_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.palette_open {
            return div().into_any_element();
        }
        let items = self.palette_items(cx);
        let total = items.len();
        let rows: Vec<AnyElement> = items
            .into_iter()
            .take(14)
            .enumerate()
            .map(|(ix, (label, hint, item))| {
                h_flex()
                    .id(("palette-row", ix))
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c::element_hover()))
                    .child(div().flex_1().truncate().text_sm().child(label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(c::text_placeholder())
                            .child(hint),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.palette_run(item.clone(), window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::bg())
                            .px_1()
                            .child(Textarea::new(&self.palette_query).appearance(false)),
                    )
                    .when(rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Nothing matches."),
                        )
                    })
                    .children(rows)
                    .when(total > 14, |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(c::text_placeholder())
                                .child(format!("…and {} more — keep typing", total - 14)),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Notices seen this session, newest first; click one to jump to it.
    pub(crate) fn notifications_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.notifications_open {
            return div().into_any_element();
        }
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
                    .rounded_md()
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
                            c::text_placeholder()
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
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
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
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
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No notifications yet."),
                        )
                    })
                    .children(rows),
            )
            .into_any_element()
    }

    /// The agent toolbar's "More" menu.
    pub(crate) fn more_menu_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.more_menu {
            return div().into_any_element();
        }
        let row = |id: &'static str, label: &'static str| {
            h_flex()
                .id(id)
                .px_2()
                .py_1p5()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .hover(|s| s.bg(c::element_hover()))
                .child(label)
        };
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pt_2()
            .flex()
            .justify_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .shadow_md()
                    .p_1()
                    .gap_0p5()
                    .child(
                        row("more-new", "New thread").on_click(cx.listener(|this, _, _, cx| {
                            this.more_menu = false;
                            this.new_thread(cx);
                        })),
                    )
                    .child(row("more-stop", "Stop current turn").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.more_menu = false;
                            this.stop(cx);
                        },
                    )))
                    .child(row("more-close", "Close this thread").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.close_thread(cx);
                        },
                    ))),
            )
            .into_any_element()
    }
}
