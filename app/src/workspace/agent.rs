//! Agent threads, history, provider preloading & model/reasoning selection,
//! prompt submission, embedded terminal dock, approvals, and streaming updates.
use std::path::PathBuf;

use gpui::*;

use crate::backend::{self, Answer, Decision, Provider, RunOptions, Snapshot, Update};
use crate::checkpoints;
use crate::sample::{self, Entry, ToolState};
use crate::status_monitor;
use crate::terminal::{TerminalDock, TerminalEvent};
use crate::transcript;
use crate::tray;
use crate::workspace::{
    relative_time, restored_entries, same_workspace, save_catalog_entry, ToastKind,
};
use crate::{title_from, Backend, Notification, SidebarMode, ViewKind, Workspace};

impl Workspace {
    /// Shows a panel, or returns to the editor if it is already open.
    pub(crate) fn open_view(&mut self, kind: ViewKind, cx: &mut Context<Self>) {
        self.view = if self.view == kind {
            ViewKind::Editor
        } else {
            kind
        };
        self.studio_agent_dock_override = None;
        self.view_gen = self.view_gen.wrapping_add(1);
        self.panel_error = None;
        self.title_tools_menu_open = false;
        self.activity_more_menu_open = false;
        match self.view {
            ViewKind::Dashboard => {
                self.refresh_forge_status(cx);
                self.refresh_beads_hub(cx);
                self.load_velum_skills(cx);
            }
            ViewKind::Colab => self.refresh_colab_hub(cx),
            ViewKind::Gojo => self.open_gojo_view(cx),
            ViewKind::Beads => self.open_beads_view(cx),
            ViewKind::Email => self.load_email_inbox(false, cx),
            ViewKind::GitHub => self.load_github_hub(cx),
            ViewKind::Diff => self.diff_panel.update(cx, |d, cx| d.refresh(cx)),
            ViewKind::Kanban => self.load_board(cx),
            ViewKind::Automations => self.load_automations(cx),
            ViewKind::Bots => self.load_bots(cx),
            ViewKind::Team => self.open_team(cx),
            ViewKind::Memory => self.load_memory(cx),
            ViewKind::Extensions => self.refresh_extensions_view(cx),
            ViewKind::Settings => {
                self.refresh_provider_auth(cx);
                self.refresh_agent_tools(cx);
                self.refresh_remote_status(cx);
            }
            ViewKind::Chat | ViewKind::Editor | ViewKind::Notebook => {}
        }
        cx.notify();
    }

    /// Reads saved conversations for the sidebar off the UI thread.
    pub(crate) fn load_history(&mut self, app: backend::AppHandle, cx: &mut Context<Self>) {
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
    pub(crate) fn active_provider(&self) -> Provider {
        self.threads
            .get(self.active)
            .map(|t| t.provider)
            .unwrap_or(self.provider)
    }

    /// Effective tool auto-approval mode (`yolo`) for the active conversation.
    /// Bot conversations carry their own per-thread setting initialized from
    /// the bot profile's `auto_approve_tools`.
    pub(crate) fn active_yolo(&self) -> bool {
        self.threads
            .get(self.active)
            .and_then(|t| t.yolo)
            .unwrap_or(self.yolo)
    }

    /// Pre-warms installed core providers (Muse, Antigravity, Claude, Codex,
    /// Bonsai, SubQ) in parallel background threads at startup so switching to
    /// Muse or opening its model/reasoning picker has zero cold-start lag.
    pub(crate) fn preload_installed_providers(&mut self, cx: &mut Context<Self>) {
        let providers: Vec<Provider> = self
            .provider_list
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|info| {
                info.installed
                    && !matches!(
                        info.id,
                        Provider::SillyTavern | Provider::OpenCode | Provider::MiMo
                    )
            })
            .map(|info| info.id)
            .collect();
        for provider in providers {
            if !self.catalog_loading.insert(provider) {
                continue;
            }
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(backend::warmup(provider));
            });
            cx.spawn(async move |this, cx| {
                let Ok(catalog) = rx.await else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.catalog_loading.remove(&provider);
                    if !catalog.models.is_empty() {
                        this.catalog_stale.remove(&provider);
                        this.catalogs.insert(provider, catalog.clone());
                        std::thread::spawn(move || save_catalog_entry(provider, catalog));
                    } else if !this.catalogs.contains_key(&provider) {
                        // Surface the notice in memory, but keep stale so transient
                        // CLI failures aren't pinned for the 6h cache TTL.
                        this.catalog_stale.insert(provider);
                        this.catalogs.insert(provider, catalog);
                    }
                    cx.notify();
                });
            })
            .detach();
            if matches!(
                provider,
                Provider::Codex | Provider::Antigravity | Provider::Muse
            ) {
                self.ensure_provider_quota(provider, false, cx);
            }
        }
    }

    /// Fetches account-level remaining usage & quota windows for `provider` off
    /// the UI thread. When `force` is false, reuses snapshots fetched within 60s.
    pub(crate) fn ensure_provider_quota(
        &mut self,
        provider: Provider,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if !force {
            if let Some(existing) = self.provider_quotas.get(&provider) {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                if now_ms.saturating_sub(existing.fetched_at_ms) < 60_000
                    && existing.status != "error"
                {
                    return;
                }
            }
        }
        if !self.provider_quota_loading.insert(provider) {
            return;
        }
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::provider_quota(provider, force));
        });
        cx.spawn(async move |this, cx| {
            let Ok(quota) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.provider_quota_loading.remove(&provider);
                // Preserve live mid-turn rate-limit windows (e.g. Claude) when
                // passive quota probing returns an empty window list.
                let keep_live = quota.windows.is_empty()
                    && this
                        .provider_quotas
                        .get(&provider)
                        .is_some_and(|prev| !prev.windows.is_empty());
                if !keep_live {
                    this.provider_quotas.insert(provider, quota);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forces a fresh model catalog and remaining-usage fetch for `provider`.
    pub(crate) fn refresh_catalog_and_quota(&mut self, provider: Provider, cx: &mut Context<Self>) {
        self.catalog_stale.insert(provider);
        if self.catalog_loading.insert(provider) {
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(backend::models_refresh(provider));
            });
            cx.spawn(async move |this, cx| {
                let Ok(catalog) = rx.await else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.catalog_loading.remove(&provider);
                    if !catalog.models.is_empty() {
                        this.catalog_stale.remove(&provider);
                        this.catalogs.insert(provider, catalog.clone());
                        std::thread::spawn(move || save_catalog_entry(provider, catalog));
                    } else {
                        this.catalogs.insert(provider, catalog);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        self.ensure_provider_quota(provider, true, cx);
        cx.notify();
    }

    /// Effective quota windows for `provider`, combining live thread rate-limit
    /// updates with the latest provider-level account quota snapshot.
    pub(crate) fn effective_quota_windows(&self, provider: Provider) -> Vec<backend::LimitWindow> {
        if let Some(thread) = self.threads.get(self.active) {
            if thread.provider == provider && !thread.rate_limits.is_empty() {
                return thread.rate_limits.clone();
            }
        }
        self.provider_quotas
            .get(&provider)
            .map(|q| q.windows.clone())
            .unwrap_or_default()
    }

    /// Starts model discovery for a provider if its catalog is missing or stale.
    /// Discovery spawns the provider CLI, so it runs off the UI thread.
    pub(crate) fn ensure_catalog(&mut self, provider: Provider, cx: &mut Context<Self>) {
        let fresh =
            self.catalogs.contains_key(&provider) && !self.catalog_stale.contains(&provider);
        if fresh || !self.catalog_loading.insert(provider) {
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
                if !catalog.models.is_empty() {
                    this.catalog_stale.remove(&provider);
                    this.catalogs.insert(provider, catalog.clone());
                    std::thread::spawn(move || save_catalog_entry(provider, catalog));
                } else if !this.catalogs.contains_key(&provider) {
                    this.catalog_stale.insert(provider);
                    this.catalogs.insert(provider, catalog);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a live thread on the backend; falls back to a notice on failure.
    pub(crate) fn new_thread(&mut self, cx: &mut Context<Self>) {
        self.persist_active_draft(cx);
        let Backend::Ready { app, sessions } = &mut self.backend else {
            return;
        };
        *sessions += 1;
        let id = format!("gpui-{}-{}", std::process::id(), sessions);
        let workspace = self
            .workspace_override
            .clone()
            .or_else(|| std::env::var("VELUM_WORKSPACE").ok());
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
            thread.skill_ids = profile.skill_ids.clone();
            thread.yolo = Some(profile.auto_approve_tools);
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
        if self.threads.len() > 1 {
            self.active += 1;
        }
        self.select(0, cx);
    }

    /// Moves the chat to a folder the user just switched to. Agent sessions
    /// are bound to the workspace they were created in, so the visible chat
    /// cannot simply change folders: select a live thread already bound to
    /// the new folder when one exists, otherwise open a fresh thread there.
    /// Without this, sending after a folder switch keeps working in the old
    /// folder until the app restarts.
    pub(crate) fn retarget_chat_to_workspace(&mut self, dir: &str, cx: &mut Context<Self>) {
        if let Some(active) = self.threads.get(self.active) {
            if same_workspace(&active.workspace, dir) {
                return;
            }
        }
        // Selecting a thread reveals the chat; a folder switch made from
        // another panel should not yank the user away from it.
        let view = self.view;
        if let Some(ix) = self
            .threads
            .iter()
            .position(|thread| same_workspace(&thread.workspace, dir))
        {
            self.select(ix, cx);
        } else {
            self.new_thread(cx);
        }
        if view != ViewKind::Chat && view != ViewKind::Editor {
            self.view = view;
        }
        self.refresh_beads_hub(cx);
    }

    /// Starts a fresh chat (Ctrl+N or "New chat"), reveals the chat pane, and focuses the composer.
    pub(crate) fn start_new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_all_overlays(window, cx);
        self.queue_edit = None;
        if self.view.is_studio_panel() {
            self.view = ViewKind::Chat;
            self.sidebar_open = true;
            self.sidebar_mode = SidebarMode::Threads;
            self.save_shell_preferences();
        } else if self.view != ViewKind::Chat {
            self.reveal_agent_dock();
        }
        self.new_thread(cx);
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Enters inline chat-title rename mode in the Chat top bar (Hermes-style title pill).
    pub(crate) fn begin_chat_title_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.threads.get(self.active).map(|t| t.title.to_string()) else {
            return;
        };
        self.thread_picker_open = false;
        self.more_menu = false;
        self.chat_title_editing = true;
        self.chat_title_input.update(cx, |s, cx| {
            s.set_value(current, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    /// Saves the edited inline chat title and returns focus to the composer.
    pub(crate) fn commit_chat_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.chat_title_input.read(cx).value().trim().to_owned();
        if !next.is_empty() {
            if let Some(thread) = self.threads.get_mut(self.active) {
                thread.title = next.into();
            }
        }
        self.chat_title_editing = false;
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Cancels inline chat-title editing without changing the title.
    pub(crate) fn cancel_chat_title_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_title_editing = false;
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Permanently deletes a saved conversation from history.
    pub(crate) fn forget_history(&mut self, tab: String, cx: &mut Context<Self>) {
        self.history.retain(|s| s.tab != tab);
        if self.saved_drafts.remove(&tab).is_some() {
            self.save_shell_preferences();
        }
        if let Some(app) = self.app_handle() {
            let tab_id = tab.clone();
            std::thread::spawn(move || {
                let _ = backend::history_forget(&app, &tab_id);
            });
        }
        cx.notify();
    }

    /// Copies the latest assistant message on the active thread to the clipboard.
    pub(crate) fn copy_last_reply(&mut self, cx: &mut Context<Self>) {
        let reply = self.threads.get(self.active).and_then(|t| {
            t.entries.iter().rev().find_map(|e| match e {
                Entry::Assistant(text) if !text.trim().is_empty() => Some(text.to_string()),
                _ => None,
            })
        });
        if let Some(text) = reply {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.notifications.push(Notification {
                tab: None,
                text: "Copied last assistant reply to clipboard.".into(),
                error: false,
            });
            cx.notify();
        }
    }

    /// Attaches an image or copied file(s) from the system clipboard into the
    /// active thread's pending context. Returns `true` if media/files were attached.
    pub(crate) fn attach_clipboard_media(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        self.attach_clipboard_item(&item, cx)
    }

    /// Attaches the image/file entries of one clipboard payload into the
    /// active thread's pending context; plain text is left alone so the
    /// caller can fall through to normal text insertion. Returns `true` if
    /// media/files were attached.
    pub(crate) fn attach_clipboard_item(
        &mut self,
        item: &ClipboardItem,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut attached = 0usize;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(img) => {
                    let ext = match img.format {
                        ImageFormat::Png => "png",
                        ImageFormat::Jpeg => "jpg",
                        ImageFormat::Gif => "gif",
                        ImageFormat::Svg => "svg",
                        ImageFormat::Webp => "webp",
                        _ => "png",
                    };
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let dest =
                        std::env::temp_dir().join(format!("velum-clip-{ts}-{attached}.{ext}"));
                    if std::fs::write(&dest, img.bytes()).is_ok() {
                        self.attach_context_path(dest.display().to_string());
                        attached += 1;
                    }
                }
                ClipboardEntry::ExternalPaths(ext) => {
                    for path in ext.paths() {
                        if path.exists() {
                            self.attach_context_path(path.display().to_string());
                            attached += 1;
                        }
                    }
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if attached > 0 {
            self.notifications.push(Notification {
                tab: None,
                text: format!(
                    "Attached {attached} clipboard item{} to Agent context.",
                    if attached == 1 { "" } else { "s" }
                ),
                error: false,
            });
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Re-sends the most recent user prompt on the active thread when idle.
    pub(crate) fn regenerate_last_turn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.threads.get(self.active).and_then(|t| {
            if t.running {
                return None;
            }
            t.entries.iter().rev().find_map(|e| match e {
                Entry::User(text) if !text.trim().is_empty() => Some(text.to_string()),
                _ => None,
            })
        });
        if let Some(text) = prompt {
            self.queue_edit = None;
            self.composer
                .update(cx, |s, cx| s.set_value(text, window, cx));
            self.send(window, cx);
        }
    }

    /// Continues a saved conversation under its durable tab id.
    pub(crate) fn resume(&mut self, tab: String, cx: &mut Context<Self>) {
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
        self.persist_active_draft(cx);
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
                    let bot_yolo = info.live.as_ref().map(|live| live.yolo).or_else(|| {
                        self.bots_view
                            .as_ref()
                            .and_then(|v| v.profiles.iter().find(|p| p.id == bot.id))
                            .map(|p| p.auto_approve_tools)
                    });
                    thread.yolo = bot_yolo;
                }
                thread.title = summary.title.clone().into();
                thread.when = relative_time(summary.modified).into();
                thread.entries = restored_entries(&info.restored);
                if let Some(draft) = self.saved_drafts.get(&summary.tab) {
                    thread.draft = draft.clone();
                }
                if thread.entries.is_empty() {
                    thread.entries.push(Entry::Notice {
                        text: "The saved transcript is empty. Send a message to continue this conversation.".into(),
                        error: false,
                    });
                }
                self.threads.insert(0, thread);
                if self.threads.len() > 1 {
                    self.active += 1;
                }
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

    pub(crate) fn attach_context_path(&mut self, path: String) {
        if let Some(thread) = self.threads.get_mut(self.active) {
            if !thread.pending_context.contains(&path) {
                thread.pending_context.push(path);
            }
        }
    }

    pub(crate) fn try_run_slash_command(
        &mut self,
        cmd: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let trimmed = cmd.trim();
        let (head, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((h, r)) => (h.to_ascii_lowercase(), r.trim()),
            None => (trimmed.to_ascii_lowercase(), ""),
        };
        match head.as_str() {
            "/new" if rest.is_empty() => {
                self.new_thread(cx);
                true
            }
            "/diff" if rest.is_empty() => {
                self.show_view(ViewKind::Diff, cx);
                true
            }
            "/terminal" if rest.is_empty() => {
                self.toggle_terminal(window, cx);
                true
            }
            "/search" if rest.is_empty() => {
                self.open_workspace_search(window, cx);
                true
            }
            "/colab" if rest.is_empty() => {
                self.show_view(ViewKind::Colab, cx);
                true
            }
            "/forge" if rest.is_empty() => {
                self.open_forge_extension(cx);
                true
            }
            "/gojo" if rest.is_empty() => {
                self.show_view(ViewKind::Gojo, cx);
                true
            }
            "/beads" => {
                if rest.eq_ignore_ascii_case("hub") || rest.eq_ignore_ascii_case("full") {
                    self.show_view(ViewKind::Beads, cx);
                } else {
                    self.toggle_chat_beads_drawer(Some(window), cx);
                }
                true
            }
            "/bead" => {
                if rest.is_empty() {
                    self.open_chat_beads_drawer_tab(super::ChatBeadsTab::Queue, Some(window), cx);
                } else {
                    self.beads_quick_create_in_chat(rest.to_string(), true, cx);
                }
                true
            }
            "/next" if rest.is_empty() => {
                self.beads_claim_next_in_chat(window, cx);
                true
            }
            "/done" => {
                let summary = (!rest.is_empty()).then(|| rest.to_string());
                self.beads_close_active_in_chat(summary, cx);
                true
            }
            "/handoff" => {
                self.beads_slash_handoff(rest, window, cx);
                true
            }
            "/remember" => {
                if let Some((key, fact)) = rest
                    .split_once(':')
                    .or_else(|| rest.split_once(char::is_whitespace))
                {
                    let key = key.trim();
                    let fact = fact.trim();
                    if !key.is_empty() && !fact.is_empty() {
                        self.beads_remember_inline(key, fact, cx);
                        return true;
                    }
                }
                self.open_chat_beads_drawer_tab(super::ChatBeadsTab::Memory, Some(window), cx);
                true
            }
            "/kernel" if rest.is_empty() => {
                self.open_kernel_picker(window, cx);
                true
            }
            "/stop" if rest.is_empty() => {
                self.stop(cx);
                true
            }
            "/checkpoint" if rest.is_empty() => {
                self.restore_last_checkpoint(Some(window), cx);
                true
            }
            _ => false,
        }
    }

    /// Injects the composer text into the currently running turn as an out-of-band
    /// steering message without cancelling or resetting the turn.
    pub(crate) fn steer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() || self.threads.is_empty() {
            return;
        }
        let Some(thread) = self.threads.get(self.active) else {
            return;
        };
        let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, thread.session.clone())
        else {
            return;
        };
        match backend::steer_session(app, &session, text) {
            Ok(()) => {
                self.composer
                    .update(cx, |state, cx| state.set_value("", window, cx));
                if let Some(active_thread) = self.threads.get_mut(self.active) {
                    active_thread.draft.clear();
                }
                self.toast(
                    "Steer queued — arrives after current tool call.",
                    super::ToastKind::Info,
                    cx,
                );
            }
            Err(err) => {
                self.toast(err, super::ToastKind::Error, cx);
            }
        }
        cx.notify();
    }

    /// Sends a prompt directly (e.g. from an interactive Artifact Card button).
    pub(crate) fn send_direct_prompt(
        &mut self,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.queue_edit = None;
        self.composer
            .update(cx, |state, cx| state.set_value(prompt, window, cx));
        self.send(window, cx);
    }

    /// Sends an automated prompt (e.g. diagnostic fix, PR review, or commit
    /// draft) without letting a stale/active `queue_edit` hijack it, while
    /// preserving any unsent composer draft and in-progress queue edit.
    pub(crate) fn send_automated_prompt(
        &mut self,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_agent_dock();
        let saved_draft = self.composer.read(cx).value().to_string();
        let saved_queue_edit = self.queue_edit.take();
        self.composer
            .update(cx, |state, cx| state.set_value(prompt, window, cx));
        self.send(window, cx);
        if !saved_draft.trim().is_empty() || saved_queue_edit.is_some() {
            self.composer
                .update(cx, |state, cx| state.set_value(saved_draft, window, cx));
        }
        self.queue_edit = saved_queue_edit;
    }

    pub(crate) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_string();
        // While editing a queued message, Enter updates it in place instead
        // of starting a new turn — but only if that queued item still exists on
        // the active thread (clearing stale `queue_edit` ids automatically).
        if let Some(message_id) = self.queue_edit.clone() {
            let still_queued = self
                .threads
                .get(self.active)
                .is_some_and(|t| t.queue.items.iter().any(|item| item.id == message_id));
            if !still_queued {
                self.queue_edit = None;
            } else {
                if text.is_empty() {
                    return;
                }
                self.composer
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.queue_edit = None;
                self.queue_action(
                    backend::QueueRequest::Edit {
                        message_id,
                        prompt: text,
                    },
                    cx,
                );
                return;
            }
        }
        if text.starts_with('/') {
            // Clear the composer BEFORE dispatching so slash commands like
            // `/next` that prefill the composer keep their populated prompt.
            let raw_before = self.composer.read(cx).value().to_string();
            self.composer
                .update(cx, |state, cx| state.set_value("", window, cx));
            if self.try_run_slash_command(&text, window, cx) {
                cx.notify();
                return;
            }
            self.composer
                .update(cx, |state, cx| state.set_value(raw_before, window, cx));
        }
        let has_context = self
            .threads
            .get(self.active)
            .is_some_and(|t| !t.pending_context.is_empty());
        if (text.is_empty() && !has_context) || self.threads.is_empty() {
            return;
        }
        let Some(thread) = self.threads.get(self.active) else {
            return;
        };
        let (Backend::Ready { app, .. }, Some(session)) = (&self.backend, thread.session.clone())
        else {
            let note = Entry::Notice {
                text: "This conversation isn't connected to the agent. Start a new thread.".into(),
                error: false,
            };
            self.push(self.active, note, cx);
            return;
        };
        // Attached paths ride at the top of the prompt as @references, and a
        // pinned Active Bead carries a concise focus line so the agent stays
        // synced with the workspace Beads graph.
        let active_bead_prefix = self
            .active_bead_info()
            .filter(|info| !text.contains(info.id.as_str()))
            .map(|info| format!("[Active Bead `{}`: {}]", info.id, info.title));
        let pending = std::mem::take(&mut self.threads[self.active].pending_context);
        let text = if pending.is_empty() {
            text
        } else {
            let refs = pending
                .into_iter()
                .map(|path| format!("@{path}"))
                .collect::<Vec<_>>()
                .join(" ");
            if text.is_empty() {
                refs
            } else {
                format!("{refs}\n\n{text}")
            }
        };
        let text = match active_bead_prefix {
            Some(prefix) if !text.is_empty() => format!("{prefix}\n\n{text}"),
            Some(prefix) => prefix,
            None => text,
        };
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
        if let Some(active_thread) = self.threads.get_mut(self.active) {
            active_thread.draft.clear();
            let removed = active_thread
                .tab
                .as_ref()
                .is_some_and(|tab| self.saved_drafts.remove(tab).is_some());
            if removed {
                self.save_shell_preferences();
            }
        }
        // Capture the pre-turn checkpoint and submit the prompt off the UI thread
        // so pressing Enter never stalls on git status/diff or CLI setup.
        let mut open_paths = self.editor.read(cx).open_tab_paths();
        open_paths.extend(self.editor_split.read(cx).open_tab_paths());
        let workspace_dir = PathBuf::from(self.workspace_path());
        let cp_label = title_from(&text);
        let app = app.clone();
        let yolo = self.active_yolo();
        let session_id = session.clone();
        let active_ix = self.active;
        let provider_label = self.threads[active_ix].provider.label();
        let already_running = self.threads[active_ix].running;
        self.threads[active_ix].running = true;
        self.checkpoint_banner_dismissed = true;
        if !already_running {
            self.threads[active_ix]
                .monitor
                .begin_connecting(provider_label);
        }
        self.ensure_status_timer(cx);
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let cp = checkpoints::capture_checkpoint(&workspace_dir, cp_label, &open_paths);
            let res = backend::send(&app, &session, &text, yolo);
            let _ = tx.send((cp, res));
        });
        cx.spawn(async move |this, cx| {
            let Ok((cp, res)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.checkpoints.push(cp);
                if let Err(error) = res {
                    if let Some(target_ix) = this
                        .threads
                        .iter()
                        .position(|t| t.session.as_deref() == Some(session_id.as_str()))
                    {
                        if !already_running {
                            this.threads[target_ix].running = false;
                            this.threads[target_ix]
                                .monitor
                                .on_turn_end("failed", Some(&error));
                        }
                        this.push(
                            target_ix,
                            Entry::Notice {
                                text: error.into(),
                                error: true,
                            },
                            cx,
                        );
                    } else {
                        this.notifications.push(Notification {
                            tab: None,
                            text: error,
                            error: true,
                        });
                        if this.notifications.len() > 50 {
                            this.notifications.drain(..this.notifications.len() - 50);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        // The user message arrives as the runner's turn_start event.
    }

    /// File/folder picker for the composer's "Add context" pill; chosen paths
    /// become chips above the composer and @references on the next send.
    pub(crate) fn add_context(&mut self, cx: &mut Context<Self>) {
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
                    this.attach_context_path(path.display().to_string());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows or hides the docked terminal (status-bar button, Ctrl+`). The
    /// shell starts in the active workspace and keeps running while hidden.
    pub(crate) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_open && self.bottom_drawer_tab != crate::BottomDrawerTab::Terminal {
            self.set_terminal_open(true, window, cx);
        } else {
            self.set_terminal_open(!self.terminal_open, window, cx);
        }
    }

    /// Shows (and focuses) the docked terminal.
    pub(crate) fn open_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_terminal_open(true, window, cx);
    }

    /// Opens the terminal dock and appends a new default shell tab (`Ctrl+Shift+``).
    pub(crate) fn new_terminal_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let already_created = self.terminal.is_some();
        self.set_terminal_open(true, window, cx);
        if already_created {
            if let Some(dock) = &self.terminal {
                dock.update(cx, |d, cx| d.add_tab("auto", Some(window), cx));
            }
        }
    }

    pub(crate) fn set_terminal_open(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_open = open;
        if open {
            self.bottom_drawer_tab = crate::BottomDrawerTab::Terminal;
            let dock = match &self.terminal {
                Some(dock) => dock.clone(),
                None => {
                    let (workspace, app) = (self.workspace_path(), self.app_handle());
                    let font_size = self.editor_font_size;
                    let dock =
                        cx.new(|cx| TerminalDock::new(workspace, app, font_size, window, cx));
                    self._terminal_events = Some(cx.subscribe_in(
                        &dock,
                        window,
                        |this, _, event: &TerminalEvent, window, cx| match event {
                            TerminalEvent::Close => {
                                this.terminal = None;
                                this.terminal_open = false;
                                this.terminal_maximized = false;
                                this._terminal_events = None;
                                cx.notify();
                            }
                            TerminalEvent::ToggleMaximize => {
                                this.terminal_maximized = !this.terminal_maximized;
                                cx.notify();
                            }
                            TerminalEvent::OpenLocation { path, row, column } => {
                                if path.is_file() {
                                    this.open_in_editor(path.clone(), *row, *column, window, cx);
                                } else if let Some(app) = this.app_handle() {
                                    let _ = backend::open_terminal_path(&app, path, *row, *column);
                                }
                            }
                            TerminalEvent::OpenUrl(url) => {
                                let lower = url.to_ascii_lowercase();
                                let is_local = lower.starts_with("http://localhost")
                                    || lower.starts_with("http://127.0.0.1")
                                    || lower.starts_with("http://0.0.0.0")
                                    || lower.starts_with("https://localhost")
                                    || lower.starts_with("https://127.0.0.1");
                                if is_local {
                                    this.view = ViewKind::Editor;
                                    this.preview_open = true;
                                    this.preview.update(cx, |p, cx| {
                                        p.open_web(url.clone(), window, cx);
                                    });
                                    cx.notify();
                                } else {
                                    crate::workspace::colab::open_external_url(url);
                                }
                            }
                        },
                    ));
                    self.terminal = Some(dock.clone());
                    dock
                }
            };
            dock.update(cx, |d, cx| d.focus_active(window, cx));
        }
        cx.notify();
    }

    /// Opens the active workspace folder in Explorer.
    pub(crate) fn open_workspace_folder(&mut self, cx: &mut Context<Self>) {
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

    pub(crate) fn stop(&mut self, cx: &mut Context<Self>) {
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
    pub(crate) fn tray_command(&mut self, command: tray::Command, cx: &mut Context<Self>) {
        match command {
            tray::Command::Open => {
                tray::show_main_window();
                let handle = self.window_handle;
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
            tray::Command::Hide => tray::hide_main_window(),
            tray::Command::Quit => {
                backend::shutdown_active();
                cx.quit();
            }
        }
    }

    /// Starts a lightweight 250ms tick loop whenever at least one thread is
    /// running so live elapsed timers, per-tool timers, and retry countdowns
    /// advance smoothly; exits cleanly when every thread returns to idle.
    pub(crate) fn ensure_status_timer(&mut self, cx: &mut Context<Self>) {
        if self._status_timer.is_some() || !self.threads.iter().any(|t| t.running) {
            return;
        }
        let task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let keep_going = this.update(cx, |this, cx| {
                let any_running = this.threads.iter().any(|t| t.running);
                if !any_running {
                    this._status_timer = None;
                    return false;
                }
                cx.notify();
                true
            });
            match keep_going {
                Ok(true) => continue,
                _ => break,
            }
        });
        self._status_timer = Some(task);
    }

    /// Stamps the elapsed duration on an open `Entry::Thinking` row when the
    /// model transitions from reasoning into a tool call, reply, or turn end.
    fn finalize_open_thinking(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(Entry::Thinking {
            body,
            duration_ms: None,
            ..
        }) = self.threads[ix].entries.last().cloned()
        else {
            return;
        };
        let dur = self.threads[ix]
            .monitor
            .thinking_started_at
            .map(|started| started.elapsed())
            .unwrap_or_else(|| self.threads[ix].monitor.thinking_duration());
        let ms = dur.as_millis().min(u64::MAX as u128) as u64;
        let label: SharedString = if ms >= 100 {
            format!("Thought for {}", status_monitor::format_duration_ms(ms)).into()
        } else {
            "Thought".into()
        };
        let last = self.threads[ix].entries.len() - 1;
        self.replace(
            ix,
            last,
            Entry::Thinking {
                label,
                body,
                duration_ms: Some(ms),
            },
            cx,
        );
    }

    pub(crate) fn apply_agent_update(
        &mut self,
        session: String,
        update: Update,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.session.as_deref() == Some(session.as_str()))
        else {
            return;
        };
        let provider_label = self.threads[ix].provider.label();
        match update {
            Update::TurnStart { prompt } => {
                self.threads[ix].running = true;
                self.threads[ix].monitor.on_turn_start(provider_label);
                self.ensure_status_timer(cx);
                if self.threads[ix].title.as_ref() == "New conversation" {
                    self.threads[ix].title = title_from(&prompt).into();
                }
                self.push(ix, Entry::User(prompt.into()), cx);
            }
            Update::SteerInjected(text) => {
                self.push(ix, Entry::Steer(text.into()), cx);
            }
            Update::Artifact(card) => {
                self.push(ix, Entry::Artifact(card), cx);
            }
            Update::ProviderProgress {
                phase,
                attempt,
                max_attempts,
                http_status,
                retry_at_ms,
            } => {
                self.threads[ix].monitor.on_provider_progress(
                    provider_label,
                    &phase,
                    attempt,
                    max_attempts,
                    http_status,
                    retry_at_ms,
                );
                self.ensure_status_timer(cx);
            }
            Update::AssistantDelta(text) => {
                self.finalize_open_thinking(ix, cx);
                self.threads[ix].monitor.on_assistant_delta(&text);
                self.ensure_status_timer(cx);
                match self.threads[ix].entries.last() {
                    Some(Entry::Assistant(previous)) => {
                        let last = self.threads[ix].entries.len() - 1;
                        let mut joined = String::with_capacity(previous.len() + text.len());
                        joined.push_str(previous);
                        joined.push_str(&text);
                        self.replace(ix, last, Entry::Assistant(joined.into()), cx);
                    }
                    _ => self.push(ix, Entry::Assistant(text.into()), cx),
                }
            }
            Update::Activity(text) => {
                let label = text.trim();
                if label.is_empty() {
                    return;
                }
                self.threads[ix].monitor.on_activity(label);
                self.ensure_status_timer(cx);
                // Only update an already-open thinking row; fleeting activity
                // lives in the live status monitor instead of cluttering chat.
                if let Some(Entry::Thinking {
                    body,
                    duration_ms: None,
                    ..
                }) = self.threads[ix].entries.last().cloned()
                {
                    let last = self.threads[ix].entries.len() - 1;
                    self.replace(
                        ix,
                        last,
                        Entry::Thinking {
                            label: label.to_owned().into(),
                            body,
                            duration_ms: None,
                        },
                        cx,
                    );
                }
            }
            Update::Reasoning(text) => {
                self.threads[ix].monitor.on_reasoning(&text);
                self.ensure_status_timer(cx);
                if let Some(Entry::Thinking {
                    label,
                    body,
                    duration_ms: None,
                }) = self.threads[ix].entries.last().cloned()
                {
                    let last = self.threads[ix].entries.len() - 1;
                    let next_body: SharedString = if text.is_empty() {
                        body
                    } else {
                        let mut joined = String::with_capacity(body.len() + text.len());
                        joined.push_str(&body);
                        joined.push_str(&text);
                        joined.into()
                    };
                    let next_label = if label.starts_with("Connecting to ") {
                        "Thinking…".into()
                    } else {
                        label
                    };
                    self.replace(
                        ix,
                        last,
                        Entry::Thinking {
                            label: next_label,
                            body: next_body,
                            duration_ms: None,
                        },
                        cx,
                    );
                } else {
                    self.push(
                        ix,
                        Entry::Thinking {
                            label: "Thinking…".into(),
                            body: text.into(),
                            duration_ms: None,
                        },
                        cx,
                    );
                }
            }
            Update::ToolStart {
                task_id,
                name,
                detail,
            } => {
                self.finalize_open_thinking(ix, cx);
                self.threads[ix].monitor.on_tool_start(
                    task_id.clone(),
                    name.clone(),
                    detail.clone(),
                );
                self.ensure_status_timer(cx);
                let title = match detail {
                    Some(detail) if !detail.is_empty() => format!("{name}  {detail}"),
                    _ => name.clone(),
                };
                let row = self.threads[ix].entries.len();
                self.threads[ix].tools.insert(task_id, row);
                let entry = Entry::Tool {
                    icon: sample::tool_icon(&name),
                    title: title.into(),
                    input: SharedString::default(),
                    detail: SharedString::default(),
                    state: ToolState::Running,
                    elapsed_ms: None,
                };
                self.push(ix, entry, cx);
            }
            Update::ToolInput {
                task_id,
                detail,
                input,
            } => {
                self.threads[ix]
                    .monitor
                    .on_tool_input(&task_id, detail.as_deref());
                if let Some(&row) = self.threads[ix].tools.get(&task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        mut title,
                        detail: out,
                        state,
                        elapsed_ms,
                        ..
                    }) = self.threads[ix].entries.get(row).cloned()
                    {
                        if let Some(d) = detail {
                            if !d.is_empty() && !title.contains("  ") {
                                title = format!("{title}  {d}").into();
                            }
                        }
                        if let Some(named) = transcript::titled_with_target(&title, &input, "") {
                            title = named.into();
                        }
                        self.replace(
                            ix,
                            row,
                            Entry::Tool {
                                icon,
                                title,
                                input: input.into(),
                                detail: out,
                                state,
                                elapsed_ms,
                            },
                            cx,
                        );
                    }
                }
            }
            Update::ToolDelta { task_id, text } => {
                self.threads[ix].monitor.on_tool_delta(&task_id, &text);
                if let Some(&row) = self.threads[ix].tools.get(&task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        input,
                        detail,
                        state,
                        elapsed_ms,
                    }) = self.threads[ix].entries.get(row).cloned()
                    {
                        let mut joined = String::with_capacity(detail.len() + text.len());
                        joined.push_str(&detail);
                        joined.push_str(&text);
                        self.replace(
                            ix,
                            row,
                            Entry::Tool {
                                icon,
                                title,
                                input,
                                detail: crate::workspace::cap_tool_output(&joined).into(),
                                state,
                                elapsed_ms,
                            },
                            cx,
                        );
                    }
                }
            }
            Update::ToolOutput { task_id, text } => {
                if let Some(&row) = self.threads[ix].tools.get(&task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        input,
                        state,
                        elapsed_ms,
                        ..
                    }) = self.threads[ix].entries.get(row).cloned()
                    {
                        let entry = Entry::Tool {
                            icon,
                            title,
                            input,
                            detail: crate::workspace::cap_tool_output(&text).into(),
                            state,
                            elapsed_ms,
                        };
                        self.replace(ix, row, entry, cx);
                    }
                }
            }
            Update::ToolEnd { task_id, failed } => {
                let elapsed_ms = self.threads[ix]
                    .monitor
                    .on_tool_end(&task_id, failed)
                    .map(|d| d.as_millis().min(u64::MAX as u128) as u64);
                if let Some(row) = self.threads[ix].tools.remove(&task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        input,
                        detail,
                        ..
                    }) = self.threads[ix].entries.get(row).cloned()
                    {
                        let title = transcript::titled_with_target(&title, &input, &detail)
                            .map_or(title, SharedString::from);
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
                                input,
                                detail,
                                state,
                                elapsed_ms,
                            },
                            cx,
                        );
                    }
                }
            }
            Update::Usage {
                used_tokens,
                window_tokens,
                estimated,
                cached_input_tokens,
                output_tokens,
                reasoning_tokens,
                elapsed_ms,
            } => {
                if let Some(used) = used_tokens {
                    self.threads[ix].context_used = Some(used);
                    self.threads[ix].context_estimated = estimated;
                }
                if window_tokens.is_some() {
                    self.threads[ix].context_window = window_tokens;
                }
                self.threads[ix].monitor.on_usage(
                    output_tokens,
                    reasoning_tokens,
                    cached_input_tokens,
                    elapsed_ms,
                );
                cx.notify();
            }
            Update::UsageReset => {
                self.threads[ix].context_used = None;
                self.threads[ix].context_window = None;
                self.threads[ix].context_estimated = false;
                self.threads[ix].rate_limits.clear();
                cx.notify();
            }
            Update::RateLimit { windows } => {
                let provider = self.threads[ix].provider;
                self.threads[ix].rate_limits = windows.clone();
                if !windows.is_empty() {
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    let entry = self.provider_quotas.entry(provider).or_insert_with(|| {
                        backend::ProviderQuota {
                            provider,
                            ..Default::default()
                        }
                    });
                    let max_util = windows
                        .iter()
                        .filter_map(|w| w.utilization)
                        .fold(0.0_f64, f64::max);
                    entry.status = if max_util >= 0.995 {
                        "limited".into()
                    } else if max_util >= 0.75 {
                        "warning".into()
                    } else {
                        "ok".into()
                    };
                    entry.windows = windows;
                    entry.note = None;
                    entry.fetched_at_ms = now_ms;
                }
                cx.notify();
            }
            Update::Todos(items) => {
                self.threads[ix].todos = items;
                cx.notify();
            }
            Update::QueueState { queue, running } => {
                self.threads[ix].queue = queue;
                self.threads[ix].running = running;
                if running {
                    self.ensure_status_timer(cx);
                }
                cx.notify();
            }
            Update::TurnEnd { status, error } => {
                self.finalize_open_thinking(ix, cx);
                self.threads[ix].running = false;
                // A turn that ends out of sight gets a toast; one on screen
                // already shows its own result.
                let on_screen = ix == self.active
                    && (self.view == ViewKind::Chat || self.is_agent_dock_visible());
                if !on_screen {
                    let title = self.threads[ix].title.clone();
                    let (text, kind) = match (&error, status.as_str()) {
                        (Some(_), _) | (None, "failed") => {
                            (format!("“{title}” failed"), ToastKind::Error)
                        }
                        (None, "cancelled") => (format!("“{title}” stopped"), ToastKind::Info),
                        (None, _) => (format!("“{title}” finished"), ToastKind::Success),
                    };
                    self.toast(text, kind, cx);
                }
                self.threads[ix].tools.clear();
                self.threads[ix]
                    .monitor
                    .on_turn_end(&status, error.as_deref());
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
                // Pull any files the agent edited on disk into unmodified tabs & Explorer,
                // and refresh the live Beads graph so claims/closes/memories appear in Chat.
                let finished_provider = self.threads[ix].provider;
                if matches!(
                    finished_provider,
                    Provider::Codex | Provider::Antigravity | Provider::Muse
                ) {
                    self.ensure_provider_quota(finished_provider, true, cx);
                }
                self.sync_disk_changes(None, cx);
                self.refresh_beads_hub(cx);
                if let Some(target_ref) = self.inline_edit_pending_ref.take() {
                    self.inline_edit_diff_ready = Some(target_ref.clone());
                    if let Some((path, before_text)) = self.inline_edit_pending_before.take() {
                        let after_text = std::fs::read_to_string(&path)
                            .map(|s| s.replace("\r\n", "\n"))
                            .unwrap_or_else(|_| before_text.clone());
                        let hunks = crate::editor::compute_inline_hunks(&before_text, &after_text);
                        if !hunks.is_empty() {
                            self.inline_edit_review = Some(crate::InlineEditReview {
                                path,
                                display_ref: target_ref,
                                before_text,
                                hunks,
                                selected_hunk: 0,
                            });
                        }
                    }
                }
                if let Some(cp_snapshot) = self.checkpoints.latest().cloned() {
                    let cp_id = cp_snapshot.id;
                    let (tx, rx) = futures::channel::oneshot::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(checkpoints::compute_touched_files(&cp_snapshot));
                    });
                    cx.spawn(async move |this, cx| {
                        let Ok(touched) = rx.await else {
                            return;
                        };
                        let _ = this.update(cx, |this, cx| {
                            if let Some(latest) = this.checkpoints.latest_mut() {
                                if latest.id == cp_id {
                                    latest.touched_files = touched;
                                    if !latest.touched_files.is_empty() {
                                        this.checkpoint_banner_dismissed = false;
                                    }
                                }
                            }
                            cx.notify();
                        });
                    })
                    .detach();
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
    pub(crate) fn interactions_event(&mut self, payload: &str, cx: &mut Context<Self>) {
        let Some((session, snapshot)) = backend::decode_interactions(payload) else {
            return;
        };
        if let Some(ix) = self
            .threads
            .iter()
            .position(|t| t.session.as_deref() == Some(session.as_str()))
        {
            self.threads[ix].approvals = snapshot;
            let approvals = self.threads[ix].approvals.clone();
            self.threads[ix].monitor.on_interactions(&approvals);
            cx.notify();
            return;
        }
        let has_live = snapshot.active
            && snapshot
                .requests
                .iter()
                .any(|r| matches!(r.status.as_str(), "pending" | "submitting"));
        if has_live {
            self.automation_approvals.insert(session, snapshot);
        } else {
            self.automation_approvals.remove(&session);
        }
        cx.notify();
    }

    /// Answers an approval request with one of its offered choices.
    pub(crate) fn respond_choice(
        &mut self,
        request: usize,
        choice: String,
        cx: &mut Context<Self>,
    ) {
        self.respond(request, Some(choice), Vec::new(), false, cx);
    }

    /// Sends the selected options or free-text response for every question of a request.
    pub(crate) fn respond_answers(
        &mut self,
        request_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self
            .threads
            .get(self.active)
            .and_then(|t| t.approvals.requests.get(request_ix))
        else {
            return;
        };
        let free_text = self.question_input.read(cx).value().trim().to_owned();
        let questions = request.questions.clone();
        let answers: Vec<Answer> = questions
            .iter()
            .map(|question| {
                let selected = self.threads[self.active]
                    .selections
                    .get(&question.id)
                    .cloned()
                    .unwrap_or_default();
                let text =
                    if question.options.is_empty() && question.free_text && !free_text.is_empty() {
                        Some(free_text.clone())
                    } else {
                        None
                    };
                Answer {
                    question_id: question.id.clone(),
                    selected,
                    text,
                }
            })
            .collect();
        let ready = questions.iter().zip(&answers).all(|(question, answer)| {
            if question.options.is_empty() && question.free_text {
                answer.text.as_deref().is_some_and(|t| !t.is_empty())
            } else {
                let count = answer.selected.len();
                count >= question.min && count <= question.max && (question.multiple || count == 1)
            }
        });
        if ready {
            self.question_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.respond(request_ix, None, answers, false, cx);
        }
    }

    pub(crate) fn respond(
        &mut self,
        request: usize,
        choice: Option<String>,
        answers: Vec<Answer>,
        cancel: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get(self.active) else {
            return;
        };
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
            Ok(snapshot) => {
                if let Some(thread) = self.threads.get_mut(self.active) {
                    thread.monitor.on_interactions(&snapshot);
                    thread.approvals = snapshot;
                }
            }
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

    /// Toggles one option of a multi-select or single-select question.
    pub(crate) fn toggle_answer(
        &mut self,
        question: String,
        option: String,
        max: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get_mut(self.active) else {
            return;
        };
        let selected = thread.selections.entry(question).or_default();
        if let Some(ix) = selected.iter().position(|label| *label == option) {
            selected.remove(ix);
        } else if max == 1 {
            selected.clear();
            selected.push(option);
        } else if selected.len() < max {
            selected.push(option);
        }
        cx.notify();
    }

    /// Applies a model from the catalog to this and future conversations.
    pub(crate) fn choose_model(&mut self, index: usize, cx: &mut Context<Self>) {
        let provider = self.active_provider();
        let Some(catalog) = self.catalogs.get(&provider) else {
            return;
        };
        let Some(model) = catalog.models.get(index).cloned() else {
            return;
        };
        let current_reasoning = self
            .threads
            .get(self.active)
            .map(|t| t.options.reasoning.clone())
            .unwrap_or_else(|| self.options.reasoning.clone());
        let reasoning = if !current_reasoning.is_empty()
            && model.efforts.iter().any(|e| e == &current_reasoning)
        {
            current_reasoning
        } else {
            model.default_effort.clone()
        };
        let options = RunOptions {
            model: model.id.clone(),
            reasoning,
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
        if provider == self.provider
            && self
                .threads
                .get(self.active)
                .is_none_or(|t| t.active_bead_id.is_none())
        {
            self.options = options.clone();
            self.save_shell_preferences();
        }
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.options = options;
        }
        cx.notify();
    }

    /// Applies a reasoning effort level for the active model/conversation.
    pub(crate) fn choose_reasoning(&mut self, effort: String, cx: &mut Context<Self>) {
        let provider = self.active_provider();
        let current_model = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.clone())
            .filter(|m| !m.is_empty())
            .or_else(|| {
                self.active_model_entry()
                    .map(|m| m.id.clone())
                    .filter(|m| !m.is_empty())
            })
            .unwrap_or_default();
        let options = RunOptions {
            model: current_model,
            reasoning: effort,
        };
        let tab = self
            .threads
            .get(self.active)
            .and_then(|thread| thread.tab.clone());
        if let (Backend::Ready { app, .. }, Some(tab)) = (&self.backend, tab) {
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
        if provider == self.provider
            && self
                .threads
                .get(self.active)
                .is_none_or(|t| t.active_bead_id.is_none())
        {
            self.options = options.clone();
            self.save_shell_preferences();
        }
        if let Some(thread) = self.threads.get_mut(self.active) {
            thread.options = options;
        }
        cx.notify();
    }

    pub(crate) fn choose_provider(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if provider == self.active_provider() {
            self.ensure_catalog(provider, cx);
            return;
        }
        self.switch_chat_provider(provider, RunOptions::default(), cx);
    }

    /// Provider sessions cannot resume one another's transcripts. Open the
    /// destination first, leaving the source usable if the handoff fails.
    pub(crate) fn switch_chat_provider(
        &mut self,
        provider: Provider,
        options: RunOptions,
        cx: &mut Context<Self>,
    ) {
        if self
            .provider_list
            .as_ref()
            .is_some_and(|list| list.iter().any(|p| p.id == provider && !p.installed))
        {
            self.toast(
                format!("Install {} before switching providers.", provider.label()),
                ToastKind::Error,
                cx,
            );
            return;
        }
        let workspace = self.workspace_path();
        let from = self.active_beads_agent();
        let to = backend::beads_canonical_agent_id(provider, None);
        let source = self.threads.get(self.active);
        let bead = source.and_then(|t| t.active_bead_id.clone());
        if self.queue_edit.is_some()
            || (bead.is_some() && source.is_some_and(|t| t.running || !t.queue.items.is_empty()))
        {
            self.toast(
                "Finish the turn and queued messages before moving this task.",
                ToastKind::Info,
                cx,
            );
            return;
        }
        if bead.is_some() && source.is_some_and(|t| !same_workspace(&workspace, &t.workspace)) {
            self.toast(
                "Open the bead’s workspace before switching providers.",
                ToastKind::Error,
                cx,
            );
            return;
        }
        let bead_context = bead.as_deref().map(|task| {
            let snap = self.beads_hub.snapshot.as_ref();
            let title = snap
                .and_then(|s| s["beads"].as_array())
                .and_then(|arr| arr.iter().find(|b| b["id"].as_str() == Some(task)))
                .and_then(|b| b["title"].as_str())
                .unwrap_or(task)
                .to_string();
            let note = snap
                .and_then(|s| s["hooks"].as_array())
                .and_then(|hooks| {
                    hooks
                        .iter()
                        .find(|h| h["bead_id"].as_str() == Some(task))
                        .and_then(|h| h["handoff_note"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .or_else(|| {
                    snap.and_then(|s| s["beads"].as_array())
                        .and_then(|arr| arr.iter().find(|b| b["id"].as_str() == Some(task)))
                        .and_then(|b| b["handoffs"].as_array())
                        .and_then(|hs| hs.last())
                        .and_then(|h| h["note"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            (title, note)
        });
        let Backend::Ready { app, sessions } = &mut self.backend else {
            self.toast(
                "Wait for the agent backend to connect.",
                ToastKind::Info,
                cx,
            );
            return;
        };
        *sessions += 1;
        let id = format!("gpui-{}-{}", std::process::id(), sessions);
        let session = match backend::new_session(
            app,
            &id,
            Some(workspace.clone()),
            provider,
            options.clone(),
            None,
        ) {
            Ok(info) => info,
            Err(err) => {
                self.toast(err, ToastKind::Error, cx);
                return;
            }
        };
        let mut next = sample::live_thread(session.id, id, provider, options.clone());
        next.workspace = session.workspace;
        let mut handoff_summary: Option<(String, String, String)> = None;
        if let Some(task) = bead {
            let (bead_title, handoff_note) =
                bead_context.unwrap_or_else(|| (task.clone(), String::new()));
            if let Err(err) = backend::beads_handoff(
                app,
                &workspace,
                &task,
                Some(&from),
                &to,
                None,
                &handoff_note,
                "provider_switch",
                true,
                true,
            ) {
                if let Some(id) = &next.session {
                    let _ = velum_code_lib::headless::discard_new_session(app, id);
                }
                self.toast(err, ToastKind::Error, cx);
                return;
            }
            for thread in &mut self.threads {
                if thread.active_bead_id.as_deref() == Some(&task)
                    && same_workspace(&thread.workspace, &workspace)
                {
                    thread.active_bead_id = None;
                }
            }
            next.title = format!("{} · {}", task, provider.label()).into();
            next.active_bead_id = Some(task.clone());
            let notice = if handoff_note.is_empty() {
                format!("Handoff for `{task}` ({bead_title}): {from} → {to}.")
            } else {
                format!("Handoff for `{task}` ({bead_title}): {from} → {to} — {handoff_note}")
            };
            next.entries.push(Entry::Notice {
                text: notice.into(),
                error: false,
            });
            handoff_summary = Some((task.clone(), bead_title, handoff_note));
            self.toast(
                format!(
                    "Moved {task} to {}. Previous messages stay in the original chat.",
                    provider.label()
                ),
                ToastKind::Success,
                cx,
            );
        } else {
            self.provider = provider;
            self.options = options;
            self.save_shell_preferences();
        }
        // Copy the draft to the new chat without forwarding past messages.
        self.persist_active_draft(cx);
        if let Some(previous) = self.threads.get(self.active) {
            next.pending_context = previous.pending_context.clone();
            next.draft = previous.draft.clone();
        }
        if let Some((task, bead_title, handoff_note)) = handoff_summary {
            if next.draft.trim().is_empty() {
                next.draft = if handoff_note.is_empty() {
                    format!(
                        "Continuing Velum Bead `{task}`: {bead_title} (handed off from `{from}`).\n\n\
                         Inspect via `beads_ready(action=\"show\", id=\"{task}\")` and continue the work."
                    )
                } else {
                    format!(
                        "Continuing Velum Bead `{task}`: {bead_title} (handed off from `{from}`).\n\
                         Handoff note: {handoff_note}\n\n\
                         Inspect via `beads_ready(action=\"show\", id=\"{task}\")` and continue the work."
                    )
                };
            } else if !handoff_note.is_empty() && !next.draft.contains(&handoff_note) {
                next.draft = format!(
                    "[Handoff from `{from}` on `{task}`: {handoff_note}]\n\n{}",
                    next.draft
                );
            }
        }
        self.threads.insert(0, next);
        self.active += 1;
        self.model_menu = false;
        let on_board = self.view == ViewKind::Beads;
        self.select(0, cx);
        if on_board {
            self.view = ViewKind::Beads;
            self.agent_dock_open = true;
        }
        self.refresh_beads_hub(cx);
    }

    /// Opens a fresh Chat thread on `provider` for a bead that was just handed off
    /// via `backend::beads_handoff`, injecting the handoff banner and context draft.
    pub(crate) fn open_handed_off_chat_thread(
        &mut self,
        provider: Provider,
        bead_id: String,
        bead_title: String,
        from_agent: Option<String>,
        handoff_note: String,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace_path();
        let to = backend::beads_canonical_agent_id(provider, None);
        let options = RunOptions::default();
        let Backend::Ready { app, sessions } = &mut self.backend else {
            self.toast(
                "Wait for the agent backend to connect.",
                ToastKind::Info,
                cx,
            );
            return;
        };
        *sessions += 1;
        let id = format!("gpui-{}-{}", std::process::id(), sessions);
        let session = match backend::new_session(
            app,
            &id,
            Some(workspace),
            provider,
            options.clone(),
            None,
        ) {
            Ok(info) => info,
            Err(err) => {
                self.toast(err, ToastKind::Error, cx);
                return;
            }
        };
        let mut next = sample::live_thread(session.id, id, provider, options);
        next.workspace = session.workspace;
        next.title = format!("{} · {}", bead_id, provider.label()).into();
        next.active_bead_id = Some(bead_id.clone());
        let from_label = from_agent
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("previous agent");
        let notice = if handoff_note.trim().is_empty() {
            format!("Handoff for `{bead_id}` ({bead_title}): {from_label} → {to}.")
        } else {
            format!(
                "Handoff for `{bead_id}` ({bead_title}): {from_label} → {to} — {}",
                handoff_note.trim()
            )
        };
        next.entries.push(Entry::Notice {
            text: notice.into(),
            error: false,
        });
        next.draft = if handoff_note.trim().is_empty() {
            format!(
                "Continue Velum Bead `{bead_id}`: {bead_title} (handed off from `{from_label}`).\n\n\
                 Inspect via `beads_ready(action=\"show\", id=\"{bead_id}\")`, finish the work, verify tests, and close with `beads_manage(action=\"close\", id=\"{bead_id}\", summary=\"...\")`."
            )
        } else {
            format!(
                "Continue Velum Bead `{bead_id}`: {bead_title} (handed off from `{from_label}`).\n\
                 Handoff note: {}\n\n\
                 Inspect via `beads_ready(action=\"show\", id=\"{bead_id}\")`, finish the work, verify tests, and close with `beads_manage(action=\"close\", id=\"{bead_id}\", summary=\"...\")`.",
                handoff_note.trim()
            )
        };
        self.persist_active_draft(cx);
        self.threads.insert(0, next);
        self.active += 1;
        self.model_menu = false;
        self.select(0, cx);
        self.reveal_agent_dock();
        self.toast(
            format!(
                "Handed off `{bead_id}` → {} and opened Chat.",
                provider.label()
            ),
            ToastKind::Success,
            cx,
        );
        self.refresh_beads_hub(cx);
    }

    /// Settings-panel provider choice: changes the default for new
    /// conversations without disturbing the visible one.
    pub(crate) fn set_default_provider(&mut self, provider: Provider, cx: &mut Context<Self>) {
        self.provider = provider;
        self.options = RunOptions::default();
        self.save_shell_preferences();
        self.ensure_catalog(provider, cx);
        cx.notify();
    }

    /// Open-card count for the sidebar Kanban badge.
    pub(crate) fn board_badge(&self) -> Option<String> {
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
    pub(crate) fn bots_badge(&self) -> Option<String> {
        self.bots_view.as_ref().map(|view| {
            view.profiles
                .iter()
                .filter(|bot| bot.enabled)
                .count()
                .to_string()
        })
    }

    /// Note count for the sidebar Memory badge.
    pub(crate) fn memory_badge(&self) -> Option<String> {
        self.memory_view
            .as_ref()
            .map(|view| view.notes.len().to_string())
    }

    /// Installed extension + Velum plugin count for the sidebar badge.
    pub(crate) fn extensions_badge(&self) -> Option<String> {
        let count = self.installed_extensions.len() + self.velum_plugins.len();
        (count > 0).then(|| count.to_string())
    }

    /// The active model's catalog entry, falling back to the catalog's default.
    pub(crate) fn active_model_entry(&self) -> Option<&velum_code_lib::headless::Model> {
        let catalog = self.catalogs.get(&self.active_provider())?;
        let current = self
            .threads
            .get(self.active)
            .map(|t| t.options.model.as_str())
            .unwrap_or(self.options.model.as_str());
        if !current.is_empty() {
            if let Some(found) = catalog.models.iter().find(|m| m.id == current) {
                return Some(found);
            }
        }
        catalog
            .models
            .iter()
            .find(|m| m.is_default)
            .or_else(|| catalog.models.first())
    }

    /// Supported reasoning effort levels for the active model (empty when unsupported).
    pub(crate) fn active_reasoning_efforts(&self) -> Vec<String> {
        self.active_model_entry()
            .map(|m| m.efforts.clone())
            .unwrap_or_default()
    }

    /// The effective reasoning effort level shown on the composer chip.
    pub(crate) fn active_reasoning(&self) -> String {
        let current = self
            .threads
            .get(self.active)
            .map(|t| t.options.reasoning.as_str())
            .unwrap_or(self.options.reasoning.as_str());
        let efforts = self.active_reasoning_efforts();
        if !current.is_empty() && (efforts.is_empty() || efforts.iter().any(|e| e == current)) {
            return current.to_owned();
        }
        if let Some(model) = self.active_model_entry() {
            if !model.default_effort.is_empty() {
                return model.default_effort.clone();
            }
            if let Some(first) = model.efforts.first() {
                return first.clone();
            }
        }
        String::new()
    }

    /// The effective model ID of the active conversation, resolving the catalog's
    /// configured or default model when no explicit override was set.
    pub(crate) fn active_model_id(&self) -> String {
        let options = self
            .threads
            .get(self.active)
            .map(|t| &t.options)
            .unwrap_or(&self.options);
        if !options.model.is_empty() {
            return options.model.clone();
        }
        if let Some(catalog) = self.catalogs.get(&self.active_provider()) {
            if !catalog.defaults.model.is_empty() {
                return catalog.defaults.model.clone();
            }
            if let Some(model) = catalog
                .models
                .iter()
                .find(|m| m.is_default)
                .or_else(|| catalog.models.first())
            {
                return model.id.clone();
            }
        }
        String::new()
    }

    /// The label of the active conversation's model, from the catalog.
    pub(crate) fn model_label(&self) -> String {
        let options = self
            .threads
            .get(self.active)
            .map(|t| &t.options)
            .unwrap_or(&self.options);
        let catalog = self.catalogs.get(&self.active_provider());
        let resolved_id = if !options.model.is_empty() {
            options.model.as_str()
        } else if let Some(cat) = catalog {
            if !cat.defaults.model.is_empty() {
                cat.defaults.model.as_str()
            } else if let Some(def) = cat
                .models
                .iter()
                .find(|m| m.is_default)
                .or_else(|| cat.models.first())
            {
                return def.label.clone();
            } else {
                return "Default model".into();
            }
        } else {
            return "Default model".into();
        };
        match catalog {
            Some(catalog) => catalog
                .models
                .iter()
                .find(|model| model.id == resolved_id)
                .map(|model| model.label.clone())
                .unwrap_or_else(|| resolved_id.to_owned()),
            None => resolved_id.to_owned(),
        }
    }

    pub(crate) fn push(&mut self, thread: usize, entry: Entry, cx: &mut Context<Self>) {
        let tab = self.threads.get(thread).and_then(|t| t.tab.clone());
        if let Entry::Notice { text, error } = &entry {
            self.notifications.push(Notification {
                tab,
                text: text.to_string(),
                error: *error,
            });
            if self.notifications.len() > 50 {
                self.notifications.drain(..self.notifications.len() - 50);
            }
        }
        let Some(target) = self.threads.get_mut(thread) else {
            return;
        };
        target.entries.push(entry.clone());
        if thread == self.active {
            self.transcript
                .update(cx, |t, cx| t.append(vec![entry], cx));
        }
    }

    pub(crate) fn replace(
        &mut self,
        thread: usize,
        row: usize,
        entry: Entry,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.threads.get_mut(thread) else {
            return;
        };
        let Some(slot) = target.entries.get_mut(row) else {
            return;
        };
        *slot = entry.clone();
        if thread == self.active {
            self.transcript
                .update(cx, |t, cx| t.replace(row, entry, cx));
        }
    }

    /// Applies a queue control action (pause, resume, remove, clear) to the active thread.
    pub(crate) fn queue_action(&mut self, request: backend::QueueRequest, cx: &mut Context<Self>) {
        let Some(session) = self
            .threads
            .get(self.active)
            .and_then(|t| t.session.clone())
        else {
            return;
        };
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::queue_request(&app, &session, request) {
            Ok(snapshot) => {
                if let Some(thread) = self.threads.get_mut(self.active) {
                    thread.queue = snapshot;
                }
            }
            Err(error) => {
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
        cx.notify();
    }

    /// Saves the active thread's composer text in memory and persists it under `settings.gpui.thread_drafts`.
    pub(crate) fn persist_active_draft(&mut self, cx: &App) {
        let Some(thread) = self.threads.get_mut(self.active) else {
            return;
        };
        let text = self.composer.read(cx).value().to_string();
        if thread.draft == text {
            return;
        }
        thread.draft = text.clone();
        let Some(tab) = thread.tab.clone() else {
            return;
        };
        let changed = if text.trim().is_empty() {
            self.saved_drafts.remove(&tab).is_some()
        } else if text.len() <= 16_384
            && self.saved_drafts.get(&tab).map(String::as_str) != Some(text.as_str())
        {
            if !self.saved_drafts.contains_key(&tab) && self.saved_drafts.len() >= 24 {
                let oldest = self.saved_drafts.keys().next().cloned();
                if let Some(oldest) = oldest {
                    self.saved_drafts.remove(&oldest);
                }
            }
            self.saved_drafts.insert(tab, text);
            true
        } else {
            false
        };
        if changed {
            self.save_shell_preferences();
        }
    }

    /// Restores the active thread's unsent draft into the composer textarea.
    pub(crate) fn restore_active_draft(&mut self, cx: &mut Context<Self>) {
        let draft = self
            .threads
            .get(self.active)
            .map(|t| t.draft.clone())
            .unwrap_or_default();
        if self.composer.read(cx).value().as_ref() == draft.as_str() {
            return;
        }
        let composer = self.composer.clone();
        let _ = self.window_handle.update(cx, |_, window, cx| {
            composer.update(cx, |state, cx| state.set_value(draft, window, cx));
        });
    }

    pub(crate) fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(entries) = self.threads.get(ix).map(|t| t.entries.clone()) else {
            return;
        };
        if ix != self.active {
            self.persist_active_draft(cx);
        }
        self.active = ix;
        self.model_preview = None;
        self.todos_expanded = false;
        self.chat_title_editing = false;
        self.queue_edit = None;
        if self.view != ViewKind::Chat && !self.view.auto_tucks_agent_dock() {
            // Preserve the active center view (Editor, Notebook, Diff, Gojo,
            // Colab, etc.) and surface the selected thread in the docked agent
            // panel; wide studios preserve their view without forcing the dock.
            self.agent_dock_open = true;
        }
        self.transcript
            .update(cx, |t, cx| t.set_entries(entries, cx));
        self.restore_active_draft(cx);
        let provider = self.active_provider();
        self.ensure_catalog(provider, cx);
        self.ensure_provider_quota(provider, false, cx);
        if self.workspace_path() != self.synced_workspace {
            self.sync_workspace_views(cx);
        }
        cx.notify();
    }

    /// Resolves the active workspace's git branch for the title bar.
    pub(crate) fn load_branch(&mut self, cx: &mut Context<Self>) {
        if self.branch_load_in_flight {
            self.branch_load_dirty = true;
            return;
        }
        self.branch_load_in_flight = true;
        self.branch_load_dirty = false;
        let workspace = self.workspace_path();
        let task = cx.background_executor().spawn(async move {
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
            cmd.output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                .unwrap_or_default()
        });
        cx.spawn(async move |this, cx| {
            let branch = task.await;
            let _ = this.update(cx, |this, cx| {
                this.branch_load_in_flight = false;
                this.branch = branch;
                if !this.quick_open_loading && !this.branch.is_empty() {
                    let count = this.workspace_files.len();
                    let detail = if count > 0 {
                        format!("{} · {count} files", this.branch)
                    } else {
                        this.branch.clone()
                    };
                    this.bootstrap
                        .complete_stage(crate::bootstrap::BootStage::Workspace, detail);
                }
                cx.notify();
                if this.branch_load_dirty {
                    this.branch_load_dirty = false;
                    this.load_branch(cx);
                }
            });
        })
        .detach();
    }

    /// Removes the active conversation from the shell, stopping its turn.
    pub(crate) fn close_thread(&mut self, cx: &mut Context<Self>) {
        self.close_thread_at(self.active, cx);
    }

    /// Closes a thread by index, stopping any running turn on it first.
    pub(crate) fn close_thread_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.more_menu = false;
        if ix >= self.threads.len() {
            return;
        }
        if ix == self.active {
            self.stop(cx);
        } else if let (Backend::Ready { app, .. }, Some(tab)) =
            (&self.backend, self.threads[ix].tab.as_deref())
        {
            let _ = backend::stop(app, tab);
        }
        self.threads.remove(ix);
        if self.threads.is_empty() {
            self.new_thread(cx);
        } else {
            let next = if ix < self.active {
                self.active - 1
            } else {
                self.active.min(self.threads.len() - 1)
            };
            self.select(next, cx);
        }
        cx.notify();
    }
}
