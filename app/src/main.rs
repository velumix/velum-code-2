#![windows_subsystem = "windows"]
//! Velum desktop shell prototype on GPUI, styled after Zed's One Dark.
mod backend;
mod palette;
mod panels;
mod sample;
mod terminal;
mod transcript;
mod tray;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use backend::{
    AgentEvent, Answer, BotProfile, BotsView, Catalog, Decision, Event as BackendEvent,
    KanbanBoard, MemoryView, Provider, ProviderInfo, Request, RunOptions, Snapshot, Summary,
    Update,
};
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    text::{TextView, TextViewStyle},
    v_flex, ActiveTheme as _, Icon, IconName, Root, Sizable as _, StyledExt as _, Theme,
    ThemeConfig, ThemeMode, TitleBar,
};
use gpui_kit_assets::IconName as KitIcon;
use palette as c;
use sample::{Entry, Thread, ToolState};
use terminal::{TerminalEvent, TerminalPanel};
use transcript::Transcript;

actions!(velum, [ToggleTerminal]);

const MONO: &str = "Cascadia Mono";
pub(crate) const CONTENT_WIDTH: f32 = 780.;

/// A thread title from the first prompt line, like Zed's agent panel.
fn title_from(prompt: &str) -> String {
    let line = prompt.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(48) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

/// The last `n` lines of tool output, for the card's preview.
fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// What the center column shows: the conversation, or one of the panels
/// reachable from the sidebar footer.
#[derive(Clone, Copy, PartialEq)]
enum ViewKind {
    Chat,
    Kanban,
    Bots,
    Memory,
    Settings,
}

/// A surfaced notice, kept for the notifications panel.
struct Notification {
    tab: Option<String>,
    text: String,
    error: bool,
}

struct Workspace {
    threads: Vec<Thread>,
    active: usize,
    sidebar_open: bool,
    view: ViewKind,
    transcript: Entity<Transcript>,
    composer: Entity<TextareaState>,
    backend: Backend,
    /// Auto-approve tool calls instead of asking.
    yolo: bool,
    /// Provider and model choices for new conversations in this shell.
    provider: Provider,
    options: RunOptions,
    /// Model catalogs by provider, loaded on demand; discovery is slow.
    catalogs: HashMap<Provider, Catalog>,
    catalog_loading: HashSet<Provider>,
    /// Every provider with its CLI presence, once the scan lands.
    provider_list: Option<Vec<ProviderInfo>>,
    model_menu: bool,
    provider_menu: bool,
    /// Saved conversations from earlier sessions.
    history: Vec<Summary>,
    /// Kanban board for the active workspace, once loaded.
    board: Option<KanbanBoard>,
    /// Bot profiles, once loaded.
    bots_view: Option<BotsView>,
    /// Memory vault contents for the active workspace, once loaded.
    memory_view: Option<MemoryView>,
    /// The last panel load/action failure, shown in the open panel.
    panel_error: Option<String>,
    /// A bot chosen in the Bots panel, consumed by the next new thread.
    pending_bot: Option<BotProfile>,
    /// Text inputs owned by the panels and overlays.
    card_title: Entity<TextareaState>,
    memory_query: Entity<TextareaState>,
    memory_title: Entity<TextareaState>,
    memory_body: Entity<TextareaState>,
    palette_query: Entity<TextareaState>,
    selected_note: Option<String>,
    /// File/folder paths attached to the next message.
    pending_context: Vec<String>,
    notifications: Vec<Notification>,
    palette_open: bool,
    notifications_open: bool,
    more_menu: bool,
    /// Current git branch of the active workspace, if it is a repository.
    branch: String,
    /// The docked terminal, kept running while hidden (as in Zed).
    terminal: Option<Entity<TerminalPanel>>,
    terminal_open: bool,
    _terminal_events: Option<Subscription>,
    /// The shell window, for restoring it from the tray.
    window_handle: AnyWindowHandle,
    /// Kept alive so the tray icon lives as long as the app.
    _tray: Option<tray::Tray>,
    _subscriptions: Vec<Subscription>,
}

enum Backend {
    Starting,
    Ready {
        app: backend::AppHandle,
        sessions: usize,
    },
    Failed(String),
}

impl Workspace {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let transcript = cx.new(|cx| Transcript::new(Vec::new(), cx));
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .placeholder("Message the Velum agent — @ to add context, / for commands")
        });
        // Enter sends, Shift+Enter keeps the newline.
        let send_on_enter = cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.send(window, cx);
                }
            },
        );

        // Inputs owned by the Kanban/Memory panels and the command palette.
        let input = |placeholder: &str, max, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, max)
                    .placeholder(placeholder.to_owned())
            })
        };
        let card_title = input("New card title — Enter adds it to Backlog", 3, window, cx);
        let card_on_enter = cx.subscribe_in(
            &card_title,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.kanban_add(window, cx);
                }
            },
        );
        let memory_query = input("Search memory — Enter searches", 3, window, cx);
        let memory_on_enter = cx.subscribe_in(
            &memory_query,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.load_memory(cx);
                }
            },
        );
        let memory_title = input("New note title", 3, window, cx);
        let memory_body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("New note body (Markdown)")
        });
        let palette_query = input(
            "Type a command, thread or saved conversation…",
            3,
            window,
            cx,
        );
        let palette_events = cx.subscribe_in(
            &palette_query,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { shift: false, .. } => this.palette_run_first(window, cx),
                _ => {}
            },
        );

        // The tray icon runs a Win32 message loop on its own thread; its menu
        // clicks arrive here as commands.
        let (tray_tx, mut tray_rx) = futures::channel::mpsc::unbounded();
        let tray = tray::spawn(tray_tx);
        let tray_active = tray.as_ref().is_some_and(tray::Tray::is_active);
        window.on_window_should_close(cx, move |_window, _cx| {
            if tray_active {
                // Closing hides the window; the tray icon brings it back.
                tray::hide_main_window();
                false
            } else {
                true
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(command) = futures::StreamExt::next(&mut tray_rx).await {
                if this
                    .update(cx, |this, cx| this.tray_command(command, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // Provider discovery scans PATH for nine CLIs; keep it off the UI thread.
        let (providers_tx, providers_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = providers_tx.send(backend::providers());
        });
        cx.spawn(async move |this, cx| {
            let Ok(list) = providers_rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.provider_list = Some(list);
                cx.notify();
            });
        })
        .detach();

        let (ready, mut events) = backend::start();
        cx.spawn(async move |this, cx| {
            let Ok(app) = ready.await else {
                let _ = this.update(cx, |this, cx| {
                    this.backend =
                        Backend::Failed("The agent backend stopped during startup.".into());
                    cx.notify();
                });
                return;
            };
            if this
                .update(cx, |this, cx| this.backend_ready(app, cx))
                .is_err()
            {
                return;
            }
            while let Some(event) = futures::StreamExt::next(&mut events).await {
                let updated = match event {
                    BackendEvent::Agent(payload) => {
                        this.update(cx, |this, cx| this.agent_event(&payload, cx))
                    }
                    BackendEvent::Interactions(payload) => {
                        this.update(cx, |this, cx| this.interactions_event(&payload, cx))
                    }
                };
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            threads: Vec::new(),
            active: 0,
            sidebar_open: true,
            view: ViewKind::Chat,
            transcript,
            composer,
            backend: Backend::Starting,
            yolo: false,
            provider: Provider::default(),
            options: RunOptions::default(),
            catalogs: HashMap::new(),
            catalog_loading: HashSet::new(),
            provider_list: None,
            model_menu: false,
            provider_menu: false,
            history: Vec::new(),
            board: None,
            bots_view: None,
            memory_view: None,
            panel_error: None,
            pending_bot: None,
            card_title,
            memory_query,
            memory_title,
            memory_body,
            palette_query,
            selected_note: None,
            pending_context: Vec::new(),
            notifications: Vec::new(),
            palette_open: false,
            notifications_open: false,
            more_menu: false,
            branch: String::new(),
            terminal: None,
            terminal_open: false,
            _terminal_events: None,
            window_handle: window.window_handle(),
            _tray: tray,
            _subscriptions: vec![
                send_on_enter,
                card_on_enter,
                memory_on_enter,
                palette_events,
            ],
        }
    }

    fn backend_ready(&mut self, app: backend::AppHandle, cx: &mut Context<Self>) {
        self.load_history(app.clone(), cx);
        // Restore this shell's saved settings before the first thread picks
        // up the default provider and approval mode.
        if let Ok(Some(profile)) = backend::preferences(&app) {
            self.apply_shell_preferences(&profile);
        }
        self.backend = Backend::Ready { app, sessions: 0 };
        self.new_thread(cx);
        // Sidebar badges come from the real board and bot list.
        self.load_board(cx);
        self.load_bots(cx);
    }

    /// Applies `settings.gpui` from the shared preferences profile.
    fn apply_shell_preferences(&mut self, profile: &serde_json::Value) {
        let Some(gpui) = profile.get("settings").and_then(|s| s.get("gpui")) else {
            return;
        };
        if let Some(provider) = gpui
            .get("provider")
            .cloned()
            .and_then(|v| serde_json::from_value::<Provider>(v).ok())
        {
            self.provider = provider;
        }
        if let Some(yolo) = gpui.get("yolo").and_then(serde_json::Value::as_bool) {
            self.yolo = yolo;
        }
        if let Some(open) = gpui
            .get("sidebar_open")
            .and_then(serde_json::Value::as_bool)
        {
            self.sidebar_open = open;
        }
    }

    /// Persists this shell's settings without blocking the UI thread.
    fn save_shell_preferences(&self) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let gpui = serde_json::json!({
            "provider": self.provider,
            "yolo": self.yolo,
            "sidebar_open": self.sidebar_open,
        });
        std::thread::spawn(move || {
            let _ = backend::save_shell_preferences(&app, gpui);
        });
    }

    /// The backend handle, once startup finished.
    fn app_handle(&self) -> Option<backend::AppHandle> {
        match &self.backend {
            Backend::Ready { app, .. } => Some(app.clone()),
            _ => None,
        }
    }

    /// The folder panels and the agent work in: the active conversation's
    /// registered workspace, else the environment, else the home folder.
    fn workspace_path(&self) -> String {
        if let Some(thread) = self.threads.get(self.active) {
            if !thread.workspace.is_empty() {
                return thread.workspace.clone();
            }
        }
        if let Ok(workspace) = std::env::var("VELUM_WORKSPACE") {
            if !workspace.is_empty() {
                return workspace;
            }
        }
        std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into())
    }

    /// Shows a panel, or returns to the conversation if it is already open.
    fn open_view(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        self.view = if self.view == kind {
            ViewKind::Chat
        } else {
            kind
        };
        self.panel_error = None;
        match self.view {
            ViewKind::Kanban => self.load_board(cx),
            ViewKind::Bots => self.load_bots(cx),
            ViewKind::Memory => self.load_memory(cx),
            ViewKind::Chat | ViewKind::Settings => {}
        }
        cx.notify();
    }

    /// Reads saved conversations for the sidebar off the UI thread.
    fn load_history(&mut self, app: backend::AppHandle, cx: &mut Context<Self>) {
        let (history_tx, history_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = history_tx.send(backend::history(&app, 40));
        });
        cx.spawn(async move |this, cx| {
            let Ok(history) = history_rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.history = history;
                cx.notify();
            });
        })
        .detach();
    }

    /// The provider of the visible conversation (or the next one).
    fn active_provider(&self) -> Provider {
        self.threads
            .get(self.active)
            .map(|t| t.provider)
            .unwrap_or(self.provider)
    }

    /// Starts model discovery for a provider if its catalog isn't loaded.
    /// Discovery spawns the provider CLI, so it runs off the UI thread.
    fn ensure_catalog(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if self.catalogs.contains_key(&provider) || !self.catalog_loading.insert(provider) {
            return;
        }
        let (catalog_tx, catalog_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = catalog_tx.send(backend::models(provider));
        });
        cx.spawn(async move |this, cx| {
            let Ok(catalog) = catalog_rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.catalog_loading.remove(&provider);
                this.catalogs.insert(provider, catalog);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a live thread on the backend; falls back to a notice on failure.
    fn new_thread(&mut self, cx: &mut Context<Self>) {
        let Backend::Ready { app, sessions } = &mut self.backend else {
            return;
        };
        *sessions += 1;
        let id = format!("gpui-{}-{}", std::process::id(), sessions);
        let workspace = std::env::var("VELUM_WORKSPACE").ok();
        // A bot chosen in the Bots panel brings its own provider and model.
        let bot = self.pending_bot.take();
        let (provider, options) = match &bot {
            Some(profile) => (profile.provider, profile.options.clone()),
            None => (self.provider, self.options.clone()),
        };
        let bot_id = bot.as_ref().map(|profile| profile.id.as_str());
        let mut thread = sample::live_thread(id.clone(), id.clone(), provider, options.clone());
        if let Some(profile) = &bot {
            thread.bot = profile.name.clone().into();
            thread.bot_id = Some(profile.id.clone());
        }
        match backend::new_session(app, &id, workspace, provider, options, bot_id) {
            Ok(info) => {
                thread.workspace = info.workspace.clone();
                thread.session = Some(info.id);
                thread.tab = Some(id);
            }
            Err(error) => {
                thread.session = None;
                thread.tab = None;
                thread.entries = vec![Entry::Notice {
                    text: format!("Couldn't start a session: {error}").into(),
                    error: true,
                }];
            }
        }
        self.threads.insert(0, thread);
        self.select(0, cx);
    }

    /// Continues a saved conversation under its durable tab id.
    fn resume(&mut self, tab: String, cx: &mut Context<Self>) {
        // Already open in this window: just switch to it.
        if let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.tab.as_deref() == Some(tab.as_str()))
        {
            self.select(ix, cx);
            return;
        }
        let Some(summary) = self.history.iter().find(|s| s.tab == tab).cloned() else {
            return;
        };
        let Backend::Ready { app, sessions } = &mut self.backend else {
            return;
        };
        *sessions += 1;
        let id = format!("gpui-{}-{}", std::process::id(), sessions);
        // The shell's model choice only applies to its own provider; a saved
        // conversation on another provider resumes with that provider's defaults.
        let options = if summary.provider == self.provider {
            self.options.clone()
        } else {
            RunOptions::default()
        };
        match backend::resume_session(
            app,
            &id,
            &summary.tab,
            summary.workspace.clone(),
            summary.provider,
            options.clone(),
        ) {
            Ok(info) => {
                let mut thread = sample::live_thread(
                    info.id.clone(),
                    summary.tab.clone(),
                    summary.provider,
                    options,
                );
                thread.workspace = info.workspace.clone();
                if let Some(bot) = &info.bot {
                    thread.bot = bot.name.clone().into();
                    thread.bot_id = Some(bot.id.clone());
                }
                thread.title = summary.title.clone().into();
                thread.when = relative_time(summary.modified).into();
                thread.entries = restored_entries(&info.restored);
                if thread.entries.is_empty() {
                    thread.entries.push(Entry::Notice {
                        text: "The saved transcript is empty. Send a message to continue this conversation.".into(),
                        error: false,
                    });
                }
                self.threads.insert(0, thread);
                self.select(0, cx);
            }
            Err(error) => {
                let note = Entry::Notice {
                    text: format!("Couldn't resume this conversation: {error}").into(),
                    error: true,
                };
                self.push(self.active, note, cx);
            }
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_string();
        if (text.is_empty() && self.pending_context.is_empty()) || self.threads.is_empty() {
            return;
        }
        let thread = &self.threads[self.active];
        let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, thread.session.clone())
        else {
            let note = Entry::Notice {
                text: "This conversation isn't connected to the agent. Start a new thread.".into(),
                error: false,
            };
            self.push(self.active, note, cx);
            return;
        };
        // Attached paths ride at the top of the prompt as @references.
        let text = if self.pending_context.is_empty() {
            text
        } else {
            let refs = self
                .pending_context
                .drain(..)
                .map(|path| format!("@{path}"))
                .collect::<Vec<_>>()
                .join(" ");
            if text.is_empty() {
                refs
            } else {
                format!("{refs}\n\n{text}")
            }
        };
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
        if let Err(error) = backend::send(app, &session, &text, self.yolo) {
            self.push(
                self.active,
                Entry::Notice {
                    text: error.into(),
                    error: true,
                },
                cx,
            );
        }
        // The user message arrives as the runner's turn_start event.
    }

    /// File/folder picker for the composer's "Add context" pill; chosen paths
    /// become chips above the composer and @references on the next send.
    fn add_context(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Add context".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(chosen))) = paths.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                for path in chosen {
                    let path = path.display().to_string();
                    if !this.pending_context.contains(&path) {
                        this.pending_context.push(path);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows or hides the docked terminal (status-bar button, Ctrl+`). The
    /// shell starts in the active workspace and keeps running while hidden.
    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_terminal_open(!self.terminal_open, window, cx);
    }

    /// Shows (and focuses) the docked terminal.
    pub(crate) fn open_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_terminal_open(true, window, cx);
    }

    fn set_terminal_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_open = open;
        if open {
            let terminal = match &self.terminal {
                Some(terminal) => terminal.clone(),
                None => {
                    let (workspace, app) = (self.workspace_path(), self.app_handle());
                    let terminal = cx.new(|cx| TerminalPanel::new(workspace, app, cx));
                    self._terminal_events = Some(cx.subscribe(
                        &terminal,
                        |this, _, event: &TerminalEvent, cx| match event {
                            TerminalEvent::Close => {
                                this.terminal = None;
                                this.terminal_open = false;
                                this._terminal_events = None;
                                cx.notify();
                            }
                        },
                    ));
                    self.terminal = Some(terminal.clone());
                    terminal
                }
            };
            let focus = terminal.read(cx).focus_handle();
            focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Opens the active workspace folder in Explorer.
    fn open_workspace_folder(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace_path();
        if let Some(app) = self.app_handle() {
            if let Err(error) = backend::open_path(&app, &workspace) {
                if !self.threads.is_empty() {
                    let note = Entry::Notice {
                        text: error.into(),
                        error: true,
                    };
                    let active = self.active;
                    self.push(active, note, cx);
                }
            }
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let session = self
            .threads
            .get(self.active)
            .and_then(|t| t.session.clone());
        if let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, session) {
            if let Err(error) = backend::stop(app, &session) {
                self.push(
                    self.active,
                    Entry::Notice {
                        text: error.into(),
                        error: true,
                    },
                    cx,
                );
            }
        }
    }

    /// Applies a tray icon click or menu choice on the UI thread.
    fn tray_command(&mut self, command: tray::Command, cx: &mut Context<Self>) {
        match command {
            tray::Command::Open => {
                tray::show_main_window();
                let handle = self.window_handle;
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
            tray::Command::Hide => tray::hide_main_window(),
            tray::Command::Quit => cx.quit(),
        }
    }

    fn agent_event(&mut self, payload: &str, cx: &mut Context<Self>) {
        let Some((session, update)) = backend::decode(payload) else {
            return;
        };
        let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.session.as_deref() == Some(session.as_str()))
        else {
            return;
        };
        match update {
            Update::TurnStart { prompt } => {
                self.threads[ix].running = true;
                if self.threads[ix].title.as_ref() == "New conversation" {
                    self.threads[ix].title = title_from(&prompt).into();
                }
                self.push(ix, Entry::User(prompt.into()), cx);
            }
            Update::AssistantDelta(text) => match self.threads[ix].entries.last() {
                Some(Entry::Assistant(previous)) => {
                    let last = self.threads[ix].entries.len() - 1;
                    let joined = format!("{previous}{text}");
                    self.replace(ix, last, Entry::Assistant(joined.into()), cx);
                }
                _ => self.push(ix, Entry::Assistant(text.into()), cx),
            },
            Update::Reasoning => {
                if !matches!(self.threads[ix].entries.last(), Some(Entry::Thinking(_))) {
                    self.push(ix, Entry::Thinking("Thinking".into()), cx);
                }
            }
            Update::ToolStart {
                task_id,
                name,
                detail,
            } => {
                let title = match detail {
                    Some(detail) if !detail.is_empty() => format!("{name}  {detail}"),
                    _ => name.clone(),
                };
                let row = self.threads[ix].entries.len();
                self.threads[ix].tools.insert(task_id, row);
                let entry = Entry::Tool {
                    icon: sample::tool_icon(&name),
                    title: title.into(),
                    detail: SharedString::default(),
                    state: ToolState::Running,
                };
                self.push(ix, entry, cx);
            }
            Update::ToolOutput { task_id, text } => {
                if let Some(&row) = self.threads[ix].tools.get(&task_id) {
                    if let Some(Entry::Tool {
                        icon, title, state, ..
                    }) = self.threads[ix].entries.get(row).cloned()
                    {
                        let entry = Entry::Tool {
                            icon,
                            title,
                            detail: tail_lines(&text, 6).into(),
                            state,
                        };
                        self.replace(ix, row, entry, cx);
                    }
                }
            }
            Update::ToolEnd { task_id, failed } => {
                if let Some(row) = self.threads[ix].tools.remove(&task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        detail,
                        ..
                    }) = self.threads[ix].entries.get(row).cloned()
                    {
                        let state = if failed {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        };
                        self.replace(
                            ix,
                            row,
                            Entry::Tool {
                                icon,
                                title,
                                detail,
                                state,
                            },
                            cx,
                        );
                    }
                }
            }
            Update::TurnEnd { error } => {
                self.threads[ix].running = false;
                self.threads[ix].tools.clear();
                // Nothing can still be pending once the turn is over.
                self.threads[ix].approvals = Snapshot::default();
                if let Some(error) = error {
                    self.push(
                        ix,
                        Entry::Notice {
                            text: error.into(),
                            error: true,
                        },
                        cx,
                    );
                }
            }
            Update::Notice(text) => self.push(
                ix,
                Entry::Notice {
                    text: text.into(),
                    error: false,
                },
                cx,
            ),
        }
        cx.notify();
    }

    /// Pending approvals/questions changed for one conversation.
    fn interactions_event(&mut self, payload: &str, cx: &mut Context<Self>) {
        let Some((session, snapshot)) = backend::decode_interactions(payload) else {
            return;
        };
        let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.session.as_deref() == Some(session.as_str()))
        else {
            return;
        };
        self.threads[ix].approvals = snapshot;
        cx.notify();
    }

    /// Answers an approval request with one of its offered choices.
    fn respond_choice(&mut self, request: usize, choice: String, cx: &mut Context<Self>) {
        self.respond(request, Some(choice), Vec::new(), false, cx);
    }

    /// Sends the selected options for every question of a request.
    fn respond_answers(&mut self, request_ix: usize, cx: &mut Context<Self>) {
        let Some(request) = self
            .threads
            .get(self.active)
            .and_then(|t| t.approvals.requests.get(request_ix))
        else {
            return;
        };
        let questions = request.questions.clone();
        let answers: Vec<Answer> = questions
            .iter()
            .map(|question| Answer {
                question_id: question.id.clone(),
                selected: self.threads[self.active]
                    .selections
                    .get(&question.id)
                    .cloned()
                    .unwrap_or_default(),
                text: None,
            })
            .collect();
        let ready = questions.iter().zip(&answers).all(|(question, answer)| {
            let count = answer.selected.len();
            count >= question.min && count <= question.max && (question.multiple || count == 1)
        });
        if ready {
            self.respond(request_ix, None, answers, false, cx);
        }
    }

    fn respond(
        &mut self,
        request: usize,
        choice: Option<String>,
        answers: Vec<Answer>,
        cancel: bool,
        cx: &mut Context<Self>,
    ) {
        let thread = &self.threads[self.active];
        let Some(request) = thread.approvals.requests.get(request) else {
            return;
        };
        let decision = Decision {
            generation: thread.approvals.generation.clone(),
            id: request.id.clone(),
            revision: request.revision,
            choice_id: choice,
            feedback: None,
            answers,
            cancel,
        };
        let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, thread.session.clone())
        else {
            return;
        };
        match backend::respond(app, &session, decision) {
            Ok(snapshot) => self.threads[self.active].approvals = snapshot,
            Err(error) => {
                let note = Entry::Notice {
                    text: error.into(),
                    error: true,
                };
                self.push(self.active, note, cx);
            }
        }
        cx.notify();
    }

    /// Toggles one option of a multi-select question.
    fn toggle_answer(
        &mut self,
        question: String,
        option: String,
        max: usize,
        cx: &mut Context<Self>,
    ) {
        let selected = self.threads[self.active]
            .selections
            .entry(question)
            .or_default();
        if let Some(ix) = selected.iter().position(|label| *label == option) {
            selected.remove(ix);
        } else if selected.len() < max {
            selected.push(option);
        }
        cx.notify();
    }

    /// Applies a model from the catalog to this and future conversations.
    fn choose_model(&mut self, index: usize, cx: &mut Context<Self>) {
        let provider = self.active_provider();
        let Some(catalog) = self.catalogs.get(&provider) else {
            return;
        };
        let Some(model) = catalog.models.get(index).cloned() else {
            return;
        };
        let options = RunOptions {
            model: model.id.clone(),
            reasoning: model.default_effort.clone(),
        };
        self.model_menu = false;
        let tab = self
            .threads
            .get(self.active)
            .and_then(|thread| thread.tab.clone());
        if let (Backend::Ready { app, .. }, Some(tab)) = (&self.backend, tab) {
            // A running turn keeps its model; the notice explains why.
            if let Err(error) = backend::configure(app, &tab, options.clone()) {
                let note = Entry::Notice {
                    text: error.into(),
                    error: true,
                };
                self.push(self.active, note, cx);
                cx.notify();
                return;
            }
        }
        // Future conversations inherit the choice only on their own provider.
        if provider == self.provider {
            self.options = options.clone();
        }
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.options = options;
        }
        cx.notify();
    }

    /// Switches provider for new conversations. A conversation's provider is
    /// fixed (as in the WebView app), so picking a different one starts a
    /// fresh thread on it; picking the current one just closes the menu.
    fn choose_provider(&mut self, provider: Provider, cx: &mut Context<Self>) {
        self.provider_menu = false;
        self.provider = provider;
        self.save_shell_preferences();
        if self
            .threads
            .get(self.active)
            .is_some_and(|t| t.provider == provider)
        {
            cx.notify();
            return;
        }
        // Model choices don't carry across providers.
        self.options = RunOptions::default();
        self.new_thread(cx);
        cx.notify();
    }

    /// Settings-panel provider choice: changes the default for new
    /// conversations without disturbing the visible one.
    fn set_default_provider(&mut self, provider: Provider, cx: &mut Context<Self>) {
        self.provider = provider;
        self.options = RunOptions::default();
        self.save_shell_preferences();
        self.ensure_catalog(provider, cx);
        cx.notify();
    }

    /// Open-card count for the sidebar Kanban badge.
    fn board_badge(&self) -> Option<String> {
        self.board.as_ref().map(|board| {
            board
                .cards
                .iter()
                .filter(|card| card.column != "done")
                .count()
                .to_string()
        })
    }

    /// Enabled-bot count for the sidebar Bots badge.
    fn bots_badge(&self) -> Option<String> {
        self.bots_view.as_ref().map(|view| {
            view.profiles
                .iter()
                .filter(|bot| bot.enabled)
                .count()
                .to_string()
        })
    }

    /// Note count for the sidebar Memory badge.
    fn memory_badge(&self) -> Option<String> {
        self.memory_view
            .as_ref()
            .map(|view| view.notes.len().to_string())
    }

    /// The label of the active conversation's model, from the catalog.
    fn model_label(&self) -> String {
        let options = self
            .threads
            .get(self.active)
            .map(|t| &t.options)
            .unwrap_or(&self.options);
        if options.model.is_empty() {
            return "Default model".into();
        }
        match self.catalogs.get(&self.active_provider()) {
            Some(catalog) => catalog
                .models
                .iter()
                .find(|model| model.id == options.model)
                .map(|model| model.label.clone())
                .unwrap_or_else(|| options.model.clone()),
            None => options.model.clone(),
        }
    }

    fn push(&mut self, thread: usize, entry: Entry, cx: &mut Context<Self>) {
        if let Entry::Notice { text, error } = &entry {
            self.notifications.push(Notification {
                tab: self.threads[thread].tab.clone(),
                text: text.to_string(),
                error: *error,
            });
            if self.notifications.len() > 50 {
                self.notifications.drain(..self.notifications.len() - 50);
            }
        }
        self.threads[thread].entries.push(entry.clone());
        if thread == self.active {
            self.transcript
                .update(cx, |t, cx| t.append(vec![entry], cx));
        }
    }

    fn replace(&mut self, thread: usize, row: usize, entry: Entry, cx: &mut Context<Self>) {
        self.threads[thread].entries[row] = entry.clone();
        if thread == self.active {
            self.transcript
                .update(cx, |t, cx| t.replace(row, entry, cx));
        }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.active = ix;
        self.view = ViewKind::Chat;
        let entries = self.threads[ix].entries.clone();
        self.transcript
            .update(cx, |t, cx| t.set_entries(entries, cx));
        let provider = self.active_provider();
        self.ensure_catalog(provider, cx);
        self.load_branch(cx);
        cx.notify();
    }

    /// Resolves the active workspace's git branch for the title bar.
    fn load_branch(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace_path();
        let (branch_tx, branch_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new("git");
            cmd.args([
                "--no-optional-locks",
                "-C",
                &workspace,
                "branch",
                "--show-current",
            ])
            .stdin(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let branch = cmd
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                .unwrap_or_default();
            let _ = branch_tx.send(branch);
        });
        cx.spawn(async move |this, cx| {
            let Ok(branch) = branch_rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.branch = branch;
                cx.notify();
            });
        })
        .detach();
    }

    /// Removes the active conversation from the shell, stopping its turn.
    fn close_thread(&mut self, cx: &mut Context<Self>) {
        self.more_menu = false;
        if self.threads.is_empty() {
            return;
        }
        self.stop(cx);
        self.threads.remove(self.active);
        if self.threads.is_empty() {
            self.new_thread(cx);
        } else {
            let next = self.active.min(self.threads.len() - 1);
            self.select(next, cx);
        }
        cx.notify();
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .threads
            .get(self.active)
            .map(|thread| thread.title.clone())
            .unwrap_or_else(|| "Velum Code".into());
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
                        .on_click(cx.listener(|this, _, _, cx| this.show_view(ViewKind::Chat, cx))),
                    )
                    .child(div().text_color(c::text_placeholder()).child("/"))
                    .child(
                        chip_button("project", project)
                            .cursor_pointer()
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
                            .on_click(cx.listener(|this, _, _, cx| this.load_branch(cx))),
                        )
                    })
                    .child(div().pl_3().text_color(c::text_placeholder()).child(title)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .pr_2()
                    .child(
                        icon_button("search", IconName::Search, "Command palette").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.palette_open = !this.palette_open;
                                this.notifications_open = false;
                                cx.notify();
                            }),
                        ),
                    )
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notifications_open = !this.notifications_open;
                            this.palette_open = false;
                            cx.notify();
                        })),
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
                            .on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.open_view(ViewKind::Settings, cx)
                                }),
                            )
                            .child("C"),
                    ),
            )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(248.))
            .h_full()
            .flex_none()
            .bg(c::surface())
            .border_r_1()
            .border_color(c::border())
            .child(
                h_flex()
                    .h(px(34.))
                    .px_3()
                    .justify_between()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text_muted())
                            .child("THREADS"),
                    )
                    .child(
                        icon_button("new-thread", IconName::Plus, "New thread")
                            .on_click(cx.listener(|this, _, _, cx| this.new_thread(cx))),
                    ),
            )
            .child(
                v_flex()
                    .id("thread-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5()
                    .children(self.threads.iter().enumerate().map(|(ix, t)| {
                        let active = ix == self.active;
                        v_flex()
                            .id(("thread", ix))
                            .px_2()
                            .py_1p5()
                            .gap_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .when(active, |d| d.bg(c::element_selected()))
                            .when(!active, |d| d.hover(|s| s.bg(c::element_hover())))
                            .on_click(cx.listener(move |this, _, _, cx| this.select(ix, cx)))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(if t.running {
                                        pulse_dot(("thread-dot", ix), c::accent())
                                            .into_any_element()
                                    } else {
                                        dot(c::text_placeholder()).into_any_element()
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
                                    .text_color(c::text_placeholder())
                                    .child(t.bot.clone())
                                    .child("·")
                                    .child(t.when.clone()),
                            )
                    }))
                    .children(self.history_section(cx)),
            )
            .child(
                v_flex()
                    .p_1p5()
                    .gap_0p5()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        nav_row(
                            "kanban",
                            IconName::LayoutDashboard,
                            "Kanban",
                            self.board_badge(),
                            self.view == ViewKind::Kanban,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_view(ViewKind::Kanban, cx)),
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
    fn history_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let open: std::collections::HashSet<&str> = self
            .threads
            .iter()
            .filter_map(|t| t.tab.as_deref())
            .collect();
        let rows: Vec<AnyElement> = self
            .history
            .iter()
            .filter(|saved| !open.contains(saved.tab.as_str()))
            .take(30)
            .map(|saved| {
                let tab = saved.tab.clone();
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
                            .gap_2()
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

    fn agent_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = self.threads.get(self.active);
        let title = thread
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Velum Code".into());
        let running = thread.is_some_and(|t| t.running);
        h_flex()
            .h(px(34.))
            .px_3()
            .gap_2()
            .flex_none()
            .bg(c::bg())
            .border_b_1()
            .border_color(c::border())
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(title),
            )
            .when(running, |d| {
                d.child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(c::accent())
                        .child(spinner("toolbar-working", c::accent()))
                        .child("Working"),
                )
                .child(
                    Button::new("stop")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Square)
                        .label("Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
            })
            .child(
                icon_button("history", IconName::Inbox, "History (sidebar)").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.sidebar_open = true;
                        this.show_view(ViewKind::Chat, cx);
                    },
                )),
            )
            .child(
                icon_button("more", IconName::Ellipsis, "More").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.more_menu = !this.more_menu;
                        cx.notify();
                    },
                )),
            )
    }

    /// The provider list, shown above the composer while open.
    fn provider_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.provider_menu {
            return div().into_any_element();
        }
        let current = self.active_provider();
        let mut rows: Vec<AnyElement> = vec![menu_note(
            "Choosing a different provider starts a new conversation.".into(),
        )];
        match &self.provider_list {
            None => rows.push(menu_note("Checking installed providers…".into())),
            Some(list) => rows.extend(list.iter().enumerate().map(|(ix, info)| {
                let provider = info.id;
                let selected = provider == current;
                let subtitle = if info.installed {
                    provider.command().to_owned()
                } else {
                    format!("{} · CLI not installed", provider.command())
                };
                h_flex()
                    .id(("provider-choice", ix))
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
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(if info.installed {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .child(provider.label()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(c::text_placeholder())
                                    .child(subtitle),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_provider(provider, cx)))
                    .into_any_element()
            })),
        }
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
                    .children(rows),
            )
            .into_any_element()
    }

    /// The model catalog, shown above the composer while open.
    fn model_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.model_menu {
            return div().into_any_element();
        }
        let current = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.clone())
            .unwrap_or_default();
        let rows: Vec<AnyElement> = match self.catalogs.get(&self.active_provider()) {
            None => vec![menu_note("Loading models…".into())],
            Some(catalog) if catalog.models.is_empty() => {
                vec![menu_note(catalog.notice.clone().unwrap_or_else(|| {
                    "The provider reported no models.".into()
                }))]
            }
            Some(catalog) => catalog
                .models
                .iter()
                .enumerate()
                .map(|(ix, model)| {
                    let selected = model.id == current || (current.is_empty() && model.is_default);
                    let description = if model.description.is_empty() {
                        model.efforts.join(", ")
                    } else {
                        model.description.clone()
                    };
                    h_flex()
                        .id(("model-choice", ix))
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
                                IconName::Cpu
                            })
                            .xsmall()
                            .text_color(if selected {
                                c::accent()
                            } else {
                                c::text_placeholder()
                            }),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(c::text())
                                        .child(model.label.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(c::text_placeholder())
                                        .child(description),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_model(ix, cx)))
                        .into_any_element()
                })
                .collect(),
        };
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
                    .children(rows),
            )
            .into_any_element()
    }

    /// Tool approvals and agent questions waiting on this conversation.
    fn approval_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = self.threads.get(self.active) else {
            return div().into_any_element();
        };
        let pending: Vec<(usize, Request)> = thread
            .approvals
            .requests
            .iter()
            .enumerate()
            .filter(|(_, request)| matches!(request.status.as_str(), "pending" | "submitting"))
            .map(|(ix, request)| (ix, request.clone()))
            .collect();
        if pending.is_empty() {
            return div().into_any_element();
        }
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_2()
            .flex()
            .justify_center()
            .child(
                v_flex().w_full().max_w(px(CONTENT_WIDTH)).gap_2().children(
                    pending
                        .into_iter()
                        .map(|(ix, request)| self.request_card(ix, request, cx)),
                ),
            )
            .into_any_element()
    }

    /// One approval or question card with its answer buttons.
    fn request_card(&self, ix: usize, request: Request, cx: &mut Context<Self>) -> AnyElement {
        let details: String = request.details.chars().take(1500).collect();
        let mut card = v_flex()
            .rounded_lg()
            .border_1()
            .border_color(c::yellow())
            .bg(c::surface())
            .shadow_md()
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(if request.kind == "question" {
                            KitIcon::MessageCircle
                        } else {
                            KitIcon::Shield
                        })
                        .small()
                        .text_color(c::yellow()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_semibold()
                            .child(request.title.clone()),
                    )
                    .when(!request.tool.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(request.tool.clone()),
                        )
                    }),
            )
            .when(!details.is_empty(), |d| {
                d.child(
                    div()
                        .max_h(px(170.))
                        .overflow_hidden()
                        .rounded_md()
                        .bg(c::editor_dark())
                        .p_2()
                        .font_family(MONO)
                        .text_xs()
                        .text_color(c::text_muted())
                        .child(details),
                )
            });
        if request.status != "pending" {
            // The decision is on its way to the provider; nothing left to click.
            card = card.child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(c::text_placeholder())
                    .child(spinner(("request-wait", ix), c::text_placeholder()))
                    .child("Waiting for confirmation…"),
            );
        } else if request.kind == "approval" {
            card = card.child(h_flex().flex_wrap().gap_2().children(
                request.choices.iter().enumerate().map(|(ci, choice)| {
                    let id = choice.id.clone();
                    let primary =
                        choice.rule.is_none() && matches!(choice.scope.as_str(), "once" | "turn");
                    request_button(("choice", ix * 100 + ci), choice.label.clone(), primary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.respond_choice(ix, id.clone(), cx)
                        }))
                }),
            ));
        } else {
            let selections = &self.threads[self.active].selections;
            for (qi, question) in request.questions.iter().enumerate() {
                card = card.child(
                    div()
                        .text_sm()
                        .text_color(c::text())
                        .child(question.question.clone()),
                );
                if !question.options.is_empty() {
                    card = card.child(h_flex().flex_wrap().gap_2().children(
                        question.options.iter().enumerate().map(|(oi, option)| {
                            let question_id = question.id.clone();
                            let label = option.label.clone();
                            let max = question.max;
                            let selected = selections
                                .get(&question_id)
                                .is_some_and(|chosen| chosen.contains(&label));
                            request_button(
                                ("option", ix * 1000 + qi * 100 + oi),
                                option.label.clone(),
                                selected,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.toggle_answer(question_id.clone(), label.clone(), max, cx)
                                },
                            ))
                        }),
                    ));
                } else if question.free_text {
                    card = card.child(div().text_xs().text_color(c::text_placeholder()).child(
                        "Free-text answers aren't available in this shell yet; decline and ask in the composer.",
                    ));
                }
            }
            card = card.child(
                h_flex()
                    .gap_2()
                    .child(
                        request_button(("decline", ix), "Decline".into(), false).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.respond(ix, None, Vec::new(), true, cx)
                            }),
                        ),
                    )
                    .child(
                        request_button(("answers", ix), "Send answers".into(), true).on_click(
                            cx.listener(move |this, _, _, cx| this.respond_answers(ix, cx)),
                        ),
                    ),
            );
        }
        card.into_any_element()
    }

    fn composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .bg(c::bg())
            .px_6()
            .pb_3()
            .pt_1()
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
                    .child(
                        div()
                            .px_1()
                            .pt_1()
                            .child(Textarea::new(&self.composer).appearance(false)),
                    )
                    .when(!self.pending_context.is_empty(), |d| {
                        d.child(h_flex().flex_wrap().px_2().pb_1().gap_1().children(
                            self.pending_context.iter().enumerate().map(|(ix, path)| {
                                let name = path
                                    .trim_end_matches(['\\', '/'])
                                    .rsplit(['\\', '/'])
                                    .next()
                                    .unwrap_or_default()
                                    .to_owned();
                                h_flex()
                                    .id(("context-chip", ix))
                                    .gap_1()
                                    .px_1p5()
                                    .h(px(20.))
                                    .rounded_full()
                                    .bg(c::element())
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::FileText).xsmall())
                                    .child(name)
                                    .child(Icon::new(KitIcon::X).xsmall())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pending_context.remove(ix);
                                        cx.notify();
                                    }))
                            }),
                        ))
                    })
                    .child(
                        h_flex()
                            .px_2()
                            .pb_2()
                            .gap_1()
                            .child(
                                pill("context", IconName::Plus, "Add context")
                                    .on_click(cx.listener(|this, _, _, cx| this.add_context(cx))),
                            )
                            .child(
                                h_flex()
                                    .id("approval-mode")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(if self.yolo {
                                        c::yellow()
                                    } else {
                                        c::text_muted()
                                    })
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Settings2).xsmall())
                                    .child(if self.yolo {
                                        "Auto-approve tools"
                                    } else {
                                        "Ask before tools"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.yolo = !this.yolo;
                                        this.save_shell_preferences();
                                        cx.notify();
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .id("provider")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(if self.provider_menu {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Bot).xsmall())
                                    .child(self.active_provider().label())
                                    .child(Icon::new(IconName::ChevronDown).xsmall())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.provider_menu = !this.provider_menu;
                                        this.model_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                h_flex()
                                    .id("model")
                                    .gap_1()
                                    .px_2()
                                    .h(px(24.))
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(if self.model_menu {
                                        c::text()
                                    } else {
                                        c::text_muted()
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .child(Icon::new(IconName::Cpu).xsmall())
                                    .child(self.model_label())
                                    .child(Icon::new(IconName::ChevronDown).xsmall())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.model_menu = !this.model_menu;
                                        this.provider_menu = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("send")
                                    .primary()
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .tooltip("Send")
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.send(window, cx)),
                                    ),
                            ),
                    ),
            )
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                icon_button("toggle-sidebar", IconName::PanelLeft, "Toggle sidebar").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.sidebar_open = !this.sidebar_open;
                        this.save_shell_preferences();
                        cx.notify();
                    }),
                ),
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
                let problems = self
                    .threads
                    .get(self.active)
                    .map(|t| {
                        t.entries
                            .iter()
                            .filter(|e| matches!(e, Entry::Notice { error: true, .. }))
                            .count()
                    })
                    .unwrap_or(0);
                let (icon, color, label) = if problems == 0 {
                    (IconName::CircleCheck, c::green(), "No problems".to_string())
                } else {
                    (
                        IconName::CircleX,
                        c::red(),
                        format!("{problems} problem{}", if problems == 1 { "" } else { "s" }),
                    )
                };
                h_flex()
                    .id("problems")
                    .gap_1()
                    .cursor_pointer()
                    .hover(|s| s.text_color(c::text()))
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.notifications_open = !this.notifications_open;
                        this.palette_open = false;
                        cx.notify();
                    }))
            })
            .child(div().flex_1())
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
                    .text_color(c::red())
                    .child(dot(c::red()))
                    .child(error.clone()),
            })
            .child(
                icon_button("status-bell", IconName::Bell, "Notifications").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.notifications_open = !this.notifications_open;
                        this.palette_open = false;
                        cx.notify();
                    },
                )),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let center: AnyElement = match self.view {
            ViewKind::Chat => v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.agent_toolbar(cx))
                .child(self.more_menu_panel(cx))
                .child(
                    self.transcript
                        .clone()
                        .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
                )
                .child(self.approval_panel(cx))
                .child(self.palette_panel(cx))
                .child(self.notifications_panel(cx))
                .child(self.provider_menu(cx))
                .child(self.model_menu(cx))
                .child(self.composer(cx))
                .into_any_element(),
            ViewKind::Kanban => v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.kanban_panel(cx))
                .into_any_element(),
            ViewKind::Bots => v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.bots_panel(cx))
                .into_any_element(),
            ViewKind::Memory => v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.memory_panel(cx))
                .into_any_element(),
            ViewKind::Settings => v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.settings_panel(cx))
                .into_any_element(),
        };
        let terminal = self.terminal.clone().filter(|_| self.terminal_open);
        v_flex()
            .size_full()
            .bg(c::bg())
            .text_color(c::text())
            .on_action(
                cx.listener(|this, _: &ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx)
                }),
            )
            .child(self.title_bar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .when(self.sidebar_open, |d| d.child(self.sidebar(cx)))
                    .child(center),
            )
            .when_some(terminal, |d, terminal| {
                d.child(
                    div()
                        .h(px(320.))
                        .flex_none()
                        .border_t_1()
                        .border_color(c::border())
                        .child(terminal),
                )
            })
            .child(self.status_bar(cx))
    }
}

pub(crate) fn render_entry(ix: usize, entry: &Entry, md_style: &TextViewStyle) -> AnyElement {
    match entry {
        Entry::User(text) => div()
            .pt_5()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .text_sm()
                    .child(text.clone()),
            )
            .into_any_element(),
        Entry::Thinking(label) => h_flex()
            .pt_3()
            .gap_1p5()
            .text_xs()
            .text_color(c::text_placeholder())
            .child(Icon::new(IconName::ChevronRight).xsmall())
            .child(label.clone())
            .into_any_element(),
        Entry::Notice { text, error } => h_flex()
            .pt_3()
            .gap_1p5()
            .text_xs()
            .text_color(if *error {
                c::red()
            } else {
                c::text_placeholder()
            })
            .child(
                Icon::new(if *error {
                    IconName::CircleX
                } else {
                    IconName::Info
                })
                .xsmall(),
            )
            .child(text.clone())
            .into_any_element(),
        Entry::Tool {
            icon,
            title,
            detail,
            state,
        } => div()
            .pt_2()
            .child(
                v_flex()
                    .rounded_md()
                    .border_1()
                    .border_color(c::border())
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .px_2()
                            .h(px(28.))
                            .gap_2()
                            .bg(c::surface())
                            .text_xs()
                            .child(Icon::new(icon.clone()).xsmall().text_color(c::text_muted()))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_color(c::text_muted())
                                    .child(title.clone()),
                            )
                            .child(match state {
                                ToolState::Done => Icon::new(IconName::Check)
                                    .xsmall()
                                    .text_color(c::green())
                                    .into_any_element(),
                                ToolState::Failed => Icon::new(IconName::CircleX)
                                    .xsmall()
                                    .text_color(c::red())
                                    .into_any_element(),
                                ToolState::Running => {
                                    spinner(("tool-spin", ix), c::accent()).into_any_element()
                                }
                            }),
                    )
                    .when(!detail.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .py_1p5()
                                .bg(c::editor_dark())
                                .border_t_1()
                                .border_color(c::border())
                                .font_family(MONO)
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(detail.clone()),
                        )
                    }),
            )
            .into_any_element(),
        Entry::Assistant(md) => div()
            .pt_3()
            .text_sm()
            .child(
                TextView::markdown(("assistant", ix), md.clone())
                    .style(md_style.clone())
                    .selectable(true),
            )
            .into_any_element(),
    }
}

/// Markdown surfaces in One Dark: code blocks on the editor background,
/// tables on the raised surface, inline code as a subtle chip.
pub(crate) fn markdown_style(cx: &App) -> TextViewStyle {
    let code_block = StyleRefinement {
        background: Some(c::editor_dark().into()),
        ..Default::default()
    };
    let table = StyleRefinement {
        background: Some(c::bg().into()),
        ..Default::default()
    };
    let table_head = StyleRefinement {
        background: Some(c::surface().into()),
        ..Default::default()
    };
    TextViewStyle {
        highlight_theme: cx.theme().highlight_theme.clone(),
        is_dark: true,
        code_block,
        table,
        table_head,
        inline_code: HighlightStyle {
            background_color: Some(c::element()),
            ..Default::default()
        },
        ..TextViewStyle::default()
    }
}

fn icon_button(id: &'static str, icon: IconName, tip: &'static str) -> Button {
    Button::new(id).ghost().xsmall().icon(icon).tooltip(tip)
}

/// A button inside an approval or question card; the primary one is filled.
fn request_button(id: (&'static str, usize), label: String, primary: bool) -> Button {
    let button = Button::new(id).small().label(label);
    if primary {
        button.primary()
    } else {
        button
    }
}

/// A muted line inside the model menu.
fn menu_note(text: String) -> AnyElement {
    div()
        .px_2()
        .py_2()
        .text_xs()
        .text_color(c::text_muted())
        .child(text)
        .into_any_element()
}

/// "now", "5m", "3h", "2d" from a unix timestamp in seconds.
fn relative_time(modified: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(modified);
    age_label(now.saturating_sub(modified))
}

fn age_label(age: u64) -> String {
    match age {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", age / 60),
        3600..=86399 => format!("{}h", age / 3600),
        _ => format!("{}d", age / 86400),
    }
}

/// Folds a saved conversation's events into transcript rows.
fn restored_entries(events: &[AgentEvent]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut tools: std::collections::HashMap<String, usize> = Default::default();
    for event in events {
        match event {
            AgentEvent::TurnStart { prompt, .. } => {
                entries.push(Entry::User(prompt.clone().into()))
            }
            AgentEvent::UserMessage { text } => entries.push(Entry::User(text.clone().into())),
            AgentEvent::AssistantDelta { text } => match entries.last_mut() {
                Some(Entry::Assistant(previous)) => {
                    *previous = format!("{previous}{text}").into();
                }
                _ => entries.push(Entry::Assistant(text.clone().into())),
            },
            AgentEvent::Reasoning { .. } => {
                if !matches!(entries.last(), Some(Entry::Thinking(_))) {
                    entries.push(Entry::Thinking("Thinking".into()));
                }
            }
            AgentEvent::ToolStart {
                task_id,
                name,
                detail,
            } => {
                let title = match detail {
                    Some(detail) if !detail.is_empty() => format!("{name}  {detail}"),
                    _ => name.clone(),
                };
                tools.insert(task_id.clone(), entries.len());
                entries.push(Entry::Tool {
                    icon: sample::tool_icon(name),
                    title: title.into(),
                    detail: SharedString::default(),
                    state: ToolState::Running,
                });
            }
            AgentEvent::ToolDelta { task_id, text }
            | AgentEvent::ToolResult {
                task_id: Some(task_id),
                text,
                ..
            } => {
                if let Some(&row) = tools.get(task_id) {
                    if let Some(Entry::Tool {
                        icon, title, state, ..
                    }) = entries.get(row).cloned()
                    {
                        entries[row] = Entry::Tool {
                            icon,
                            title,
                            detail: tail_lines(text, 6).into(),
                            state,
                        };
                    }
                }
            }
            AgentEvent::ToolEnd {
                task_id, status, ..
            } => {
                if let Some(row) = tools.remove(task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        detail,
                        ..
                    }) = entries.get(row).cloned()
                    {
                        let state = if matches!(status.as_str(), "failed" | "blocked" | "cancelled")
                        {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        };
                        entries[row] = Entry::Tool {
                            icon,
                            title,
                            detail,
                            state,
                        };
                    }
                }
            }
            AgentEvent::Notice { text } => entries.push(Entry::Notice {
                text: text.clone().into(),
                error: false,
            }),
            _ => {}
        }
    }
    entries
}

fn pill(id: &'static str, icon: IconName, label: &'static str) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_1()
        .px_2()
        .h(px(24.))
        .rounded_md()
        .text_xs()
        .text_color(c::text_muted())
        .cursor_pointer()
        .hover(|s| s.bg(c::element_hover()))
        .child(Icon::new(icon).xsmall())
        .child(label)
}

fn chip(id: &'static str, icon: IconName, label: String, color: Hsla) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_1()
        .px_1p5()
        .h(px(22.))
        .rounded_md()
        .hover(|s| s.bg(c::element_hover()))
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(label)
}

fn chip_button(id: &'static str, label: String) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_0p5()
        .px_1p5()
        .h(px(22.))
        .rounded_md()
        .font_medium()
        .hover(|s| s.bg(c::element_hover()))
        .child(label)
        .child(
            Icon::new(IconName::ChevronDown)
                .xsmall()
                .text_color(c::text_muted()),
        )
}

fn nav_row(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    badge: Option<String>,
    active: bool,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_2()
        .px_2()
        .h(px(28.))
        .rounded_md()
        .text_sm()
        .text_color(if active { c::text() } else { c::text_muted() })
        .cursor_pointer()
        .when(active, |d| d.bg(c::element_selected()))
        .when(!active, |d| {
            d.hover(|s| s.bg(c::element_hover()).text_color(c::text()))
        })
        .child(Icon::new(icon).small())
        .child(div().flex_1().child(label))
        .when_some(badge, |d, b| {
            d.child(
                div()
                    .px_1p5()
                    .rounded_full()
                    .bg(c::element())
                    .text_xs()
                    .child(b),
            )
        })
}

fn dot(color: Hsla) -> Div {
    div().size(px(7.)).rounded_full().bg(color).flex_none()
}

/// A status dot that breathes while its work is live. Synced so every live
/// dot pulses together, and capped at 30 fps: with demand-driven vsync this
/// is what keeps the window waking, so it shouldn't wake it more than needed.
fn pulse_dot(id: impl Into<ElementId>, color: Hsla) -> AnimationElement<Div> {
    dot(color).with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(1400))
            .repeat_synced()
            .with_easing(pulsating_between(0.3, 1.))
            .with_max_fps(30.),
        |dot, opacity| dot.opacity(opacity),
    )
}

/// A spinning loader for in-flight work (gpui-component's `Spinner` can't
/// cap its frame rate).
fn spinner(id: impl Into<ElementId>, color: Hsla) -> AnimationElement<Icon> {
    Icon::new(IconName::LoaderCircle)
        .xsmall()
        .text_color(color)
        .with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(900))
                .repeat_synced()
                .with_max_fps(60.),
            |icon, delta| icon.transform(Transformation::rotate(percentage(delta))),
        )
}

/// Side-by-side installs drop a `side-by-side.txt` next to the executable:
/// the shell then runs with its own identity and config directory (the
/// backend's `VELUM_ISOLATED_TEST` + `VELUM_CODE_CONFIG_DIR` contract), so it
/// never hands off to a running WebView app. The file's first non-comment
/// line may name the config directory; otherwise it defaults to
/// `%LOCALAPPDATA%\Velum Code GPUI\config`. Explicit environment wins.
fn apply_sidecar_env() {
    if std::env::var_os("VELUM_ISOLATED_TEST").is_some()
        || std::env::var_os("VELUM_CODE_CONFIG_DIR").is_some()
    {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(dir.join("side-by-side.txt")) else {
        return;
    };
    let named = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(std::path::PathBuf::from);
    let config = named.or_else(|| {
        std::env::var_os("LOCALAPPDATA").map(|base| {
            std::path::PathBuf::from(base)
                .join("Velum Code GPUI")
                .join("config")
        })
    });
    if let Some(config) = config {
        std::env::set_var("VELUM_ISOLATED_TEST", "1");
        std::env::set_var("VELUM_CODE_CONFIG_DIR", config);
    }
}

fn main() {
    apply_sidecar_env();
    // The backend relaunches this executable as its per-turn MCP tool adapter.
    if velum_code_lib::headless::tool_adapter_main() {
        return;
    }
    let app = gpui_platform::application().with_assets(gpui_kit_assets::Assets);
    app.run(|cx: &mut App| {
        gpui_component::init(cx);
        cx.bind_keys([KeyBinding::new("ctrl-`", ToggleTerminal, None)]);
        let config: ThemeConfig =
            serde_json::from_str(include_str!("../assets/one-dark.json")).expect("theme json");
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::global_mut(cx).apply_config(&Rc::new(config));

        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(760.), px(480.))),
            ..TitleBar::window_options()
        };
        cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .expect("open window");
        cx.activate(true);
    });
}
