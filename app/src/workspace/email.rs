//! Built-in Email Inbox (`ViewKind::Email`): browse, search, paginate, read
//! threads, triage (read/unread, star, archive, trash), compose/reply, and hand
//! messages directly to the AI agent from inside VelumCode.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::backend::{
    self, EmailAccountSummary, EmailAction, EmailFolder, EmailMessage, EmailSummary,
    SendEmailOptions,
};
use crate::ui::UiStyled as _;
use crate::{palette as c, SettingsCategory, ViewKind, Workspace, MONO};

pub(crate) struct EmailHubState {
    pub(crate) accounts: Vec<EmailAccountSummary>,
    pub(crate) active_gateway_id: Option<String>,
    pub(crate) folder: EmailFolder,
    pub(crate) search_input: Entity<TextareaState>,
    pub(crate) messages: Vec<EmailSummary>,
    pub(crate) next_page_token: Option<String>,
    pub(crate) result_size_estimate: Option<u64>,
    pub(crate) selected_id: Option<String>,
    pub(crate) reading: Option<EmailMessage>,
    pub(crate) thread_messages: Vec<EmailMessage>,
    pub(crate) loading_list: bool,
    pub(crate) loading_more: bool,
    pub(crate) loading_message: bool,
    pub(crate) loading_thread: bool,
    pub(crate) sending: bool,
    pub(crate) acting: bool,
    pub(crate) error: Option<String>,
    pub(crate) notice: Option<(String, bool)>,
    pub(crate) compose_open: bool,
    pub(crate) reply_to_id: Option<String>,
    pub(crate) reply_thread_id: Option<String>,
    pub(crate) compose_to: Entity<TextareaState>,
    pub(crate) compose_cc: Entity<TextareaState>,
    pub(crate) compose_subject: Entity<TextareaState>,
    pub(crate) compose_body: Entity<TextareaState>,
    pub(crate) load_gen: u64,
    pub(crate) read_gen: u64,
}

impl EmailHubState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let single_line =
            |placeholder: &'static str, window: &mut Window, cx: &mut Context<Workspace>| {
                cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 1)
                        .placeholder(placeholder)
                })
            };
        let multi_line =
            |placeholder: &'static str, window: &mut Window, cx: &mut Context<Workspace>| {
                cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .rows(10)
                        .placeholder(placeholder)
                })
            };
        let search_input = single_line(
            "Search mail (e.g. from:github, is:unread, invoice)…",
            window,
            cx,
        );
        let compose_to = single_line("To (recipient@example.com)", window, cx);
        let compose_cc = single_line("CC (optional)", window, cx);
        let compose_subject = single_line("Subject", window, cx);
        let compose_body = multi_line("Write your email…", window, cx);

        cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    let raw = state.read(cx).value().to_string();
                    if raw.contains(['\r', '\n']) {
                        let clean = raw.replace(['\r', '\n'], "");
                        state.update(cx, |s, cx| s.set_value(clean, window, cx));
                    }
                    this.load_email_inbox(false, cx);
                }
            },
        )
        .detach();

        for (field, next_field) in [
            (&compose_to, compose_cc.clone()),
            (&compose_cc, compose_subject.clone()),
            (&compose_subject, compose_body.clone()),
        ] {
            cx.subscribe_in(
                field,
                window,
                move |_this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                        let raw = state.read(cx).value().to_string();
                        if raw.contains(['\r', '\n']) {
                            let clean = raw.replace(['\r', '\n'], "");
                            state.update(cx, |s, cx| s.set_value(clean, window, cx));
                        }
                        next_field.update(cx, |s, cx| s.focus(window, cx));
                    }
                },
            )
            .detach();
        }

        Self {
            accounts: Vec::new(),
            active_gateway_id: None,
            folder: EmailFolder::Inbox,
            search_input,
            messages: Vec::new(),
            next_page_token: None,
            result_size_estimate: None,
            selected_id: None,
            reading: None,
            thread_messages: Vec::new(),
            loading_list: false,
            loading_more: false,
            loading_message: false,
            loading_thread: false,
            sending: false,
            acting: false,
            error: None,
            notice: None,
            compose_open: false,
            reply_to_id: None,
            reply_thread_id: None,
            compose_to,
            compose_cc,
            compose_subject,
            compose_body,
            load_gen: 0,
            read_gen: 0,
        }
    }
}

impl Workspace {
    /// Badge for the Email activity bar icon showing unread count in loaded inbox
    /// (or connected dot when accounts are ready).
    pub(crate) fn email_badge(&self) -> Option<String> {
        let unread = self.email_hub.messages.iter().filter(|m| m.unread).count();
        if unread > 0 {
            return Some(if unread > 99 {
                "99+".into()
            } else {
                unread.to_string()
            });
        }
        None
    }

    /// Open the Email Inbox view, optionally focusing a specific connected gateway ID.
    pub(crate) fn open_email_inbox(&mut self, gateway_id: Option<String>, cx: &mut Context<Self>) {
        let already_open = self.view == ViewKind::Email;
        if let Some(id) = gateway_id.filter(|s| !s.trim().is_empty()) {
            self.email_hub.active_gateway_id = Some(id);
        }
        self.show_view(ViewKind::Email, cx);
        if already_open {
            self.load_email_inbox(false, cx);
        }
    }

    /// Refresh connected email accounts and fetch the first page (or next page when `append` is true).
    pub(crate) fn load_email_inbox(&mut self, append: bool, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let accounts = backend::list_email_accounts(&app);
        self.email_hub.accounts = accounts.clone();
        if accounts.is_empty() {
            self.email_hub.active_gateway_id = None;
            self.email_hub.messages.clear();
            self.email_hub.reading = None;
            self.email_hub.thread_messages.clear();
            self.email_hub.next_page_token = None;
            self.email_hub.loading_list = false;
            self.email_hub.loading_more = false;
            self.email_hub.error = None;
            cx.notify();
            return;
        }
        let active_id = match &self.email_hub.active_gateway_id {
            Some(id) if accounts.iter().any(|a| &a.gateway_id == id) => id.clone(),
            _ => {
                let first = accounts[0].gateway_id.clone();
                self.email_hub.active_gateway_id = Some(first.clone());
                first
            }
        };

        let page_token = if append {
            match self.email_hub.next_page_token.clone() {
                Some(tok) if !tok.trim().is_empty() => Some(tok),
                _ => return,
            }
        } else {
            None
        };

        self.email_hub.load_gen = self.email_hub.load_gen.wrapping_add(1);
        let gen = self.email_hub.load_gen;
        let folder = self.email_hub.folder;
        let query = self
            .email_hub
            .search_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if append {
            self.email_hub.loading_more = true;
        } else {
            self.email_hub.loading_list = true;
            self.email_hub.error = None;
        }
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = backend::list_email_page(
                &app,
                &active_id,
                Some(folder),
                &query,
                25,
                page_token.as_deref(),
                false,
            );
            let _ = tx.send(res);
        });

        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.email_hub.load_gen != gen {
                    return;
                }
                this.email_hub.loading_list = false;
                this.email_hub.loading_more = false;
                match res {
                    Ok(page) => {
                        this.email_hub.error = None;
                        this.email_hub.next_page_token = page.next_page_token;
                        this.email_hub.result_size_estimate = page.result_size_estimate;
                        if append {
                            for msg in page.messages {
                                if !this.email_hub.messages.iter().any(|m| m.id == msg.id) {
                                    this.email_hub.messages.push(msg);
                                }
                            }
                        } else {
                            this.email_hub.messages = page.messages;
                            if let Some(sel) = this.email_hub.selected_id.clone() {
                                if !this.email_hub.messages.iter().any(|m| m.id == sel) {
                                    this.email_hub.selected_id = None;
                                    this.email_hub.reading = None;
                                    this.email_hub.thread_messages.clear();
                                }
                            }
                        }
                    }
                    Err(err) => {
                        this.email_hub.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_email_message(&mut self, message_id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let gw_id = self.email_hub.active_gateway_id.clone().unwrap_or_default();
        self.email_hub.compose_open = false;
        self.email_hub.selected_id = Some(message_id.clone());
        self.email_hub.thread_messages.clear();
        self.email_hub.loading_message = true;
        self.email_hub.loading_thread = false;
        self.email_hub.read_gen = self.email_hub.read_gen.wrapping_add(1);
        let gen = self.email_hub.read_gen;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::read_email_opts(
                &app,
                &gw_id,
                &message_id,
                Some(backend::DEFAULT_MAX_BODY_CHARS),
            ));
        });

        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.email_hub.read_gen != gen {
                    return;
                }
                this.email_hub.loading_message = false;
                match res {
                    Ok(msg) => {
                        this.email_hub.reading = Some(msg);
                    }
                    Err(err) => {
                        this.email_hub.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_email_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        if thread_id.trim().is_empty() || self.email_hub.loading_thread {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let gw_id = self.email_hub.active_gateway_id.clone().unwrap_or_default();
        let gen = self.email_hub.read_gen;
        self.email_hub.loading_thread = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::read_email_thread(
                &app,
                &gw_id,
                &thread_id,
                Some(12_000),
            ));
        });

        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.email_hub.read_gen != gen {
                    return;
                }
                this.email_hub.loading_thread = false;
                match res {
                    Ok(msgs) => {
                        let count = msgs.len();
                        this.email_hub.thread_messages = msgs;
                        this.email_hub.notice =
                            Some((format!("Loaded thread ({count} message(s))."), false));
                    }
                    Err(err) => {
                        this.email_hub.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_email_action(
        &mut self,
        message_id: String,
        action: EmailAction,
        cx: &mut Context<Self>,
    ) {
        if self.email_hub.acting {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let gw_id = self.email_hub.active_gateway_id.clone().unwrap_or_default();
        self.email_hub.acting = true;
        cx.notify();

        let id_for_thread = message_id.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::modify_email(&app, &gw_id, &id_for_thread, action));
        });

        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.email_hub.acting = false;
                match res {
                    Ok(_) => match action {
                        EmailAction::MarkRead => {
                            if let Some(m) = this
                                .email_hub
                                .messages
                                .iter_mut()
                                .find(|m| m.id == message_id)
                            {
                                m.unread = false;
                            }
                            if let Some(r) = this.email_hub.reading.as_mut() {
                                if r.id == message_id {
                                    r.unread = false;
                                    r.labels.retain(|l| l != "UNREAD");
                                }
                            }
                            this.email_hub.notice = Some(("Marked as read.".into(), false));
                        }
                        EmailAction::MarkUnread => {
                            if let Some(m) = this
                                .email_hub
                                .messages
                                .iter_mut()
                                .find(|m| m.id == message_id)
                            {
                                m.unread = true;
                            }
                            if let Some(r) = this.email_hub.reading.as_mut() {
                                if r.id == message_id {
                                    r.unread = true;
                                    if !r.labels.iter().any(|l| l == "UNREAD") {
                                        r.labels.push("UNREAD".into());
                                    }
                                }
                            }
                            this.email_hub.notice = Some(("Marked as unread.".into(), false));
                        }
                        EmailAction::Star => {
                            if let Some(m) = this
                                .email_hub
                                .messages
                                .iter_mut()
                                .find(|m| m.id == message_id)
                            {
                                m.starred = true;
                            }
                            if let Some(r) = this.email_hub.reading.as_mut() {
                                if r.id == message_id {
                                    r.starred = true;
                                }
                            }
                            this.email_hub.notice = Some(("Starred message.".into(), false));
                        }
                        EmailAction::Unstar => {
                            if let Some(m) = this
                                .email_hub
                                .messages
                                .iter_mut()
                                .find(|m| m.id == message_id)
                            {
                                m.starred = false;
                            }
                            if let Some(r) = this.email_hub.reading.as_mut() {
                                if r.id == message_id {
                                    r.starred = false;
                                }
                            }
                            this.email_hub.notice = Some(("Removed star.".into(), false));
                        }
                        EmailAction::Archive | EmailAction::Trash => {
                            this.email_hub.messages.retain(|m| m.id != message_id);
                            if this.email_hub.selected_id.as_deref() == Some(&message_id) {
                                this.email_hub.selected_id = None;
                                this.email_hub.reading = None;
                                this.email_hub.thread_messages.clear();
                            }
                            let label = if action == EmailAction::Archive {
                                "Archived message."
                            } else {
                                "Moved message to Trash."
                            };
                            this.email_hub.notice = Some((label.into(), false));
                        }
                    },
                    Err(err) => {
                        this.email_hub.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_email_compose(
        &mut self,
        reply_to: Option<EmailMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.email_hub.compose_open = true;
        if let Some(orig) = reply_to {
            let to = if !orig.reply_to.trim().is_empty() {
                orig.reply_to.clone()
            } else {
                orig.from.clone()
            };
            let subj = if orig.subject.trim().to_ascii_lowercase().starts_with("re:") {
                orig.subject.trim().to_string()
            } else {
                format!("Re: {}", orig.subject.trim())
            };
            self.email_hub.reply_to_id = Some(orig.id);
            self.email_hub.reply_thread_id = (!orig.thread_id.is_empty()).then_some(orig.thread_id);
            self.email_hub
                .compose_to
                .update(cx, |s, cx| s.set_value(to, window, cx));
            self.email_hub
                .compose_cc
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.email_hub
                .compose_subject
                .update(cx, |s, cx| s.set_value(subj, window, cx));
            self.email_hub
                .compose_body
                .update(cx, |s, cx| s.set_value("", window, cx));
        } else {
            self.email_hub.reply_to_id = None;
            self.email_hub.reply_thread_id = None;
            self.email_hub
                .compose_to
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.email_hub
                .compose_cc
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.email_hub
                .compose_subject
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.email_hub
                .compose_body
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn send_composed_email(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.email_hub.sending {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let gw_id = self.email_hub.active_gateway_id.clone().unwrap_or_default();
        let opts = SendEmailOptions {
            to: self.email_hub.compose_to.read(cx).value().trim().to_owned(),
            cc: self.email_hub.compose_cc.read(cx).value().trim().to_owned(),
            subject: self
                .email_hub
                .compose_subject
                .read(cx)
                .value()
                .trim()
                .to_owned(),
            body: self.email_hub.compose_body.read(cx).value().to_string(),
            reply_to_message_id: self.email_hub.reply_to_id.clone(),
            thread_id: self.email_hub.reply_thread_id.clone(),
        };
        if opts.body.trim().is_empty() {
            self.email_hub.notice = Some(("Write a message body before sending.".into(), true));
            cx.notify();
            return;
        }

        self.email_hub.sending = true;
        self.email_hub.notice = Some(("Sending email…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::send_email_opts(&app, &gw_id, &opts));
        });

        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.email_hub.sending = false;
                    match res {
                        Ok(_) => {
                            this.email_hub.compose_open = false;
                            this.email_hub.reply_to_id = None;
                            this.email_hub.reply_thread_id = None;
                            this.email_hub
                                .compose_body
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            this.email_hub.notice = Some(("Email sent.".into(), false));
                        }
                        Err(err) => {
                            this.email_hub.notice = Some((err, true));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn ask_agent_about_email(
        &mut self,
        msg: &EmailMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snippet: String = msg.body_text.chars().take(1800).collect();
        let prompt = format!(
            "Please summarize this email and suggest a concise reply (do not send anything until I confirm):\n\nMessage ID: {}\nFrom: {}\nDate: {}\nSubject: {}\n\n{}",
            msg.id, msg.from, msg.date, msg.subject, snippet
        );
        self.prefill_agent_composer(prompt, window, cx);
    }

    pub(crate) fn email_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let accounts = &self.email_hub.accounts;
        let active_gw = self.email_hub.active_gateway_id.as_deref();
        let loading_list = self.email_hub.loading_list;

        let header = h_flex()
            .w_full()
            .px_4()
            .py_2p5()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(c::border())
            .bg(c::surface())
            .child(Icon::new(IconName::Inbox).small().text_color(c::accent()))
            .child(
                div()
                    .text_base()
                    .font_semibold()
                    .text_color(c::text())
                    .child("Email Inbox"),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .items_center()
                    .overflow_hidden()
                    .children(accounts.iter().enumerate().map(|(idx, acct)| {
                        let is_active = active_gw == Some(acct.gateway_id.as_str());
                        let gid = acct.gateway_id.clone();
                        let label = if acct.account_email.trim().is_empty() {
                            acct.name.clone()
                        } else {
                            acct.account_email.clone()
                        };
                        let btn = Button::new(("email-acct", idx))
                            .xsmall()
                            .label(format!("{}: {label}", acct.provider.label()));
                        let btn = if is_active {
                            btn.primary()
                        } else {
                            btn.ghost()
                        };
                        btn.on_click(cx.listener(move |this, _, _, cx| {
                            this.email_hub.active_gateway_id = Some(gid.clone());
                            this.email_hub.selected_id = None;
                            this.email_hub.reading = None;
                            this.email_hub.thread_messages.clear();
                            this.load_email_inbox(false, cx);
                        }))
                    })),
            )
            .child(
                Button::new("email-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .label(if loading_list {
                        "Loading…"
                    } else {
                        "Refresh"
                    })
                    .disabled(loading_list)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load_email_inbox(false, cx);
                    })),
            )
            .when(!accounts.is_empty(), |row| {
                row.child(
                    Button::new("email-compose-btn")
                        .primary()
                        .xsmall()
                        .icon(IconName::Plus)
                        .label("Compose")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_email_compose(None, window, cx);
                        })),
                )
            })
            .child(
                Button::new("email-manage-accounts")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Settings)
                    .label("Accounts")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_category = SettingsCategory::Gateways;
                        this.show_view(ViewKind::Settings, cx);
                    })),
            );

        if accounts.is_empty() {
            return v_flex()
                .size_full()
                .bg(c::bg())
                .child(header)
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p_8()
                        .gap_3()
                        .child(Icon::new(IconName::Inbox).large().text_color(c::accent()))
                        .child(
                            div()
                                .text_base()
                                .font_semibold()
                                .text_color(c::text())
                                .child("No email account connected yet"),
                        )
                        .child(
                            div()
                                .max_w(px(460.))
                                .text_center()
                                .text_meta()
                                .text_color(c::text_muted())
                                .child("Sign in with Gmail or Outlook in Settings -> Gateways & Webhooks to browse, search, triage, and reply to emails right inside VelumCode (and let AI agents read your inbox via MCP)."),
                        )
                        .child(
                            Button::new("email-connect-cta")
                                .primary()
                                .small()
                                .icon(IconName::Settings)
                                .label("Connect Gmail / Outlook in Settings")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.settings_category = SettingsCategory::Gateways;
                                    this.gw_kind = backend::GatewayKind::Email;
                                    this.show_view(ViewKind::Settings, cx);
                                })),
                        ),
                )
                .into_any_element();
        }

        let folder_bar = h_flex()
            .w_full()
            .px_4()
            .py_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(c::border())
            .bg(c::bg())
            .child(
                h_flex().gap_1().items_center().children(
                    EmailFolder::ALL_FOLDERS
                        .iter()
                        .enumerate()
                        .map(|(i, &folder)| {
                            let on = self.email_hub.folder == folder;
                            let btn = Button::new(("email-folder", i))
                                .xsmall()
                                .label(folder.label());
                            let btn = if on { btn.primary() } else { btn.ghost() };
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.email_hub.folder = folder;
                                this.load_email_inbox(false, cx);
                            }))
                        }),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(220.))
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .radius_control()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .px_2()
                            .child(Textarea::new(&self.email_hub.search_input).appearance(false)),
                    )
                    .child(
                        Button::new("email-search-go")
                            .xsmall()
                            .icon(IconName::Search)
                            .label("Search")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_email_inbox(false, cx);
                            })),
                    )
                    .child(
                        Button::new("email-search-clear")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Clear search")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.email_hub
                                    .search_input
                                    .update(cx, |s, cx| s.set_value("", window, cx));
                                this.load_email_inbox(false, cx);
                            })),
                    ),
            );

        let notice_banner = self.email_hub.notice.clone().map(|(msg, is_err)| {
            h_flex()
                .w_full()
                .px_4()
                .py_1p5()
                .gap_2()
                .items_center()
                .bg(c::surface())
                .border_b_1()
                .border_color(if is_err { c::red() } else { c::green() })
                .child(
                    div()
                        .flex_1()
                        .text_meta()
                        .text_color(if is_err { c::red() } else { c::green() })
                        .child(msg),
                )
                .child(
                    Button::new("email-notice-dismiss")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.email_hub.notice = None;
                            cx.notify();
                        })),
                )
        });

        let left_list = self.email_list_pane(cx);
        let right_pane = if self.email_hub.compose_open {
            self.email_compose_pane(cx)
        } else {
            self.email_reader_pane(cx)
        };

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(folder_bar)
            .when_some(notice_banner, |root, banner| root.child(banner))
            .when_some(self.email_hub.error.clone(), |root, err| {
                root.child(
                    h_flex()
                        .w_full()
                        .px_4()
                        .py_2()
                        .gap_2()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(c::red())
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .xsmall()
                                .text_color(c::red()),
                        )
                        .child(div().flex_1().text_meta().text_color(c::red()).child(err)),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(left_list)
                    .child(right_pane),
            )
            .into_any_element()
    }

    fn email_list_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let msgs = &self.email_hub.messages;
        let selected_id = self.email_hub.selected_id.as_deref();
        let count_note = match self.email_hub.result_size_estimate {
            Some(est) if est > msgs.len() as u64 => {
                format!("Showing {} of ~{}", msgs.len(), est)
            }
            _ => format!("{} message(s)", msgs.len()),
        };

        v_flex()
            .w(px(390.))
            .flex_none()
            .h_full()
            .min_h_0()
            .border_r_1()
            .border_color(c::border())
            .bg(c::surface())
            .child(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .border_b_1()
                    .border_color(c::border())
                    .justify_between()
                    .child(
                        div()
                            .text_caption()
                            .text_color(c::text_muted())
                            .child(format!("{} · {count_note}", self.email_hub.folder.label())),
                    )
                    .when(self.email_hub.loading_list, |row| {
                        row.child(
                            div()
                                .text_caption()
                                .text_color(c::accent())
                                .child("Syncing…"),
                        )
                    }),
            )
            .child(
                div()
                    .id("email-msg-list-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .w_full()
                            .when(msgs.is_empty() && !self.email_hub.loading_list, |col| {
                                col.child(
                                    div()
                                        .p_6()
                                        .text_center()
                                        .text_meta()
                                        .text_color(c::text_muted())
                                        .child("No messages matched this folder/search."),
                                )
                            })
                            .children(msgs.iter().enumerate().map(|(idx, m)| {
                                let is_sel = selected_id == Some(m.id.as_str());
                                let mid = m.id.clone();
                                let from_display = short_sender(&m.from);
                                let date_display = short_email_date(&m.date);
                                let subject_display = if m.subject.trim().is_empty() {
                                    "(No subject)".to_string()
                                } else {
                                    m.subject.clone()
                                };
                                let snippet_display: String = m.snippet.chars().take(120).collect();

                                v_flex()
                                    .id(("email-row", idx))
                                    .w_full()
                                    .px_3()
                                    .py_2p5()
                                    .gap_1()
                                    .border_b_1()
                                    .border_color(c::border())
                                    .cursor_pointer()
                                    .bg(if is_sel {
                                        c::element_selected()
                                    } else {
                                        c::surface()
                                    })
                                    .hover(|s| s.bg(c::element_hover()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_email_message(mid.clone(), cx);
                                    }))
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .items_center()
                                            .when(m.unread, |row| {
                                                row.child(
                                                    div()
                                                        .w(px(7.))
                                                        .h(px(7.))
                                                        .rounded_full()
                                                        .bg(c::accent())
                                                        .flex_none(),
                                                )
                                            })
                                            .when(m.starred, |row| {
                                                row.child(
                                                    div()
                                                        .text_caption()
                                                        .text_color(c::yellow())
                                                        .child("★"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_meta()
                                                    .when(m.unread, |d| d.font_semibold())
                                                    .text_color(c::text())
                                                    .child(from_display),
                                            )
                                            .when(m.has_attachments, |row| {
                                                row.child(
                                                    Icon::new(IconName::FileText)
                                                        .xsmall()
                                                        .text_color(c::text_muted()),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .font_family(MONO)
                                                    .text_caption()
                                                    .text_color(c::text_subtle())
                                                    .child(date_display),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .truncate()
                                            .text_meta()
                                            .when(m.unread, |d| d.font_semibold())
                                            .text_color(if m.unread {
                                                c::text()
                                            } else {
                                                c::text_muted()
                                            })
                                            .child(subject_display),
                                    )
                                    .when(!snippet_display.is_empty(), |col| {
                                        col.child(
                                            div()
                                                .w_full()
                                                .truncate()
                                                .text_caption()
                                                .text_color(c::text_subtle())
                                                .child(snippet_display),
                                        )
                                    })
                            }))
                            .when(self.email_hub.next_page_token.is_some(), |col| {
                                col.child(
                                    h_flex().w_full().p_3().justify_center().child(
                                        Button::new("email-load-more")
                                            .ghost()
                                            .xsmall()
                                            .label(if self.email_hub.loading_more {
                                                "Loading more…"
                                            } else {
                                                "Load More"
                                            })
                                            .disabled(self.email_hub.loading_more)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.load_email_inbox(true, cx);
                                            })),
                                    ),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn email_compose_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let is_reply = self.email_hub.reply_to_id.is_some();
        let field_row = |label: &'static str, input: &Entity<TextareaState>| {
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .w(px(64.))
                        .text_caption()
                        .font_semibold()
                        .text_color(c::text_muted())
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .radius_control()
                        .border_1()
                        .border_color(c::border_strong())
                        .bg(c::surface())
                        .px_2()
                        .child(Textarea::new(input).appearance(false)),
                )
        };

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .p_5()
            .gap_3()
            .bg(c::bg())
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_base()
                            .font_semibold()
                            .text_color(c::text())
                            .child(if is_reply {
                                "Reply to Email"
                            } else {
                                "Compose New Email"
                            }),
                    )
                    .child(
                        Button::new("email-compose-cancel")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.email_hub.compose_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(field_row("To", &self.email_hub.compose_to))
            .child(field_row("CC", &self.email_hub.compose_cc))
            .child(field_row("Subject", &self.email_hub.compose_subject))
            .child(
                div()
                    .flex_1()
                    .min_h(px(200.))
                    .radius_control()
                    .border_1()
                    .border_color(c::border_strong())
                    .bg(c::surface())
                    .p_2()
                    .child(Textarea::new(&self.email_hub.compose_body).appearance(false)),
            )
            .child(
                h_flex().gap_2().justify_end().child(
                    Button::new("email-send-now")
                        .primary()
                        .small()
                        .icon(IconName::ArrowRight)
                        .label(if self.email_hub.sending {
                            "Sending…"
                        } else {
                            "Send Email"
                        })
                        .disabled(self.email_hub.sending)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.send_composed_email(window, cx);
                        })),
                ),
            )
            .into_any_element()
    }

    fn email_reader_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.email_hub.loading_message {
            return v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Icon::new(IconName::LoaderCircle).text_color(c::accent()))
                .child(
                    div()
                        .text_meta()
                        .text_color(c::text_muted())
                        .child("Loading message…"),
                )
                .into_any_element();
        }

        let Some(msg) = self.email_hub.reading.clone() else {
            return v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    Icon::new(IconName::Inbox)
                        .large()
                        .text_color(c::text_subtle()),
                )
                .child(
                    div()
                        .text_meta()
                        .text_color(c::text_muted())
                        .child("Select an email from the list to read it here."),
                )
                .into_any_element();
        };

        let acting = self.email_hub.acting;
        let msg_for_reply = msg.clone();
        let msg_for_ai = msg.clone();
        let id_read = msg.id.clone();
        let id_star = msg.id.clone();
        let id_archive = msg.id.clone();
        let id_trash = msg.id.clone();
        let thread_id = msg.thread_id.clone();
        let body_for_copy = msg.body_text.clone();
        let read_action = if msg.unread {
            EmailAction::MarkRead
        } else {
            EmailAction::MarkUnread
        };
        let star_action = if msg.starred {
            EmailAction::Unstar
        } else {
            EmailAction::Star
        };

        let toolbar = h_flex()
            .w_full()
            .px_4()
            .py_2()
            .gap_1p5()
            .items_center()
            .flex_wrap()
            .border_b_1()
            .border_color(c::border())
            .bg(c::surface())
            .child(
                Button::new("email-act-reply")
                    .primary()
                    .xsmall()
                    .icon(IconName::ArrowLeft)
                    .label("Reply")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_email_compose(Some(msg_for_reply.clone()), window, cx);
                    })),
            )
            .child(
                Button::new("email-act-read")
                    .ghost()
                    .xsmall()
                    .icon(if msg.unread {
                        IconName::Check
                    } else {
                        IconName::EyeOff
                    })
                    .label(if msg.unread {
                        "Mark Read"
                    } else {
                        "Mark Unread"
                    })
                    .disabled(acting)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_email_action(id_read.clone(), read_action, cx);
                    })),
            )
            .child(
                Button::new("email-act-star")
                    .ghost()
                    .xsmall()
                    .label(if msg.starred {
                        "★ Unstar"
                    } else {
                        "☆ Star"
                    })
                    .disabled(acting)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_email_action(id_star.clone(), star_action, cx);
                    })),
            )
            .child(
                Button::new("email-act-archive")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Inbox)
                    .label("Archive")
                    .disabled(acting)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_email_action(id_archive.clone(), EmailAction::Archive, cx);
                    })),
            )
            .child(
                Button::new("email-act-trash")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Delete)
                    .label("Trash")
                    .disabled(acting)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_email_action(id_trash.clone(), EmailAction::Trash, cx);
                    })),
            )
            .when(!thread_id.is_empty(), |row| {
                row.child(
                    Button::new("email-act-thread")
                        .ghost()
                        .xsmall()
                        .icon(IconName::BookOpen)
                        .label(if self.email_hub.loading_thread {
                            "Loading Thread…"
                        } else {
                            "Full Thread"
                        })
                        .disabled(self.email_hub.loading_thread)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load_email_thread(thread_id.clone(), cx);
                        })),
                )
            })
            .child(
                Button::new("email-act-copy")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Copy)
                    .label("Copy")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(body_for_copy.clone()));
                        this.email_hub.notice =
                            Some(("Copied email body to clipboard.".into(), false));
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                Button::new("email-act-ai")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Bot)
                    .label("Ask AI")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_agent_about_email(&msg_for_ai, window, cx);
                    })),
            );

        let cards: Vec<EmailMessage> = if !self.email_hub.thread_messages.is_empty() {
            self.email_hub.thread_messages.clone()
        } else {
            vec![msg.clone()]
        };

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .bg(c::bg())
            .child(toolbar)
            .child(
                div()
                    .id("email-reader-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_5()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(860.))
                            .gap_4()
                            .child(
                                v_flex()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child(if msg.subject.trim().is_empty() {
                                                "(No subject)".to_string()
                                            } else {
                                                msg.subject.clone()
                                            }),
                                    )
                                    .when(!msg.labels.is_empty(), |col| {
                                        col.child(h_flex().gap_1().flex_wrap().children(
                                            msg.labels.iter().take(8).map(|lbl| {
                                                div()
                                                    .px_1p5()
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(c::surface())
                                                    .border_1()
                                                    .border_color(c::border())
                                                    .font_family(MONO)
                                                    .text_caption()
                                                    .text_color(c::text_muted())
                                                    .child(lbl.clone())
                                            }),
                                        ))
                                    }),
                            )
                            .children(cards.into_iter().map(|item| {
                                v_flex()
                                    .w_full()
                                    .p_4()
                                    .gap_3()
                                    .radius_surface()
                                    .border_1()
                                    .border_color(c::border())
                                    .bg(c::surface())
                                    .child(
                                        v_flex()
                                            .gap_1()
                                            .pb_2p5()
                                            .border_b_1()
                                            .border_color(c::border())
                                            .child(
                                                h_flex()
                                                    .justify_between()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_meta()
                                                            .font_semibold()
                                                            .text_color(c::text())
                                                            .child(format!("From: {}", item.from)),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family(MONO)
                                                            .text_caption()
                                                            .text_color(c::text_subtle())
                                                            .child(item.date),
                                                    ),
                                            )
                                            .when(!item.to.trim().is_empty(), |col| {
                                                col.child(
                                                    div()
                                                        .text_caption()
                                                        .text_color(c::text_muted())
                                                        .child(format!("To: {}", item.to)),
                                                )
                                            })
                                            .when(!item.cc.trim().is_empty(), |col| {
                                                col.child(
                                                    div()
                                                        .text_caption()
                                                        .text_color(c::text_muted())
                                                        .child(format!("CC: {}", item.cc)),
                                                )
                                            }),
                                    )
                                    .when(!item.attachments.is_empty(), |col| {
                                        col.child(h_flex().gap_1p5().flex_wrap().children(
                                            item.attachments.iter().map(|att| {
                                                h_flex()
                                                    .px_2()
                                                    .py_1()
                                                    .gap_1()
                                                    .items_center()
                                                    .radius_control()
                                                    .bg(c::bg())
                                                    .border_1()
                                                    .border_color(c::border())
                                                    .child(
                                                        Icon::new(IconName::FileText)
                                                            .xsmall()
                                                            .text_color(c::accent()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_caption()
                                                            .text_color(c::text())
                                                            .child(format!(
                                                                "{} ({})",
                                                                att.filename,
                                                                human_bytes(att.size)
                                                            )),
                                                    )
                                            }),
                                        ))
                                    })
                                    .child(
                                        div()
                                            .w_full()
                                            .text_sm()
                                            .text_color(c::text())
                                            .child(item.body_text),
                                    )
                            })),
                    ),
            )
            .into_any_element()
    }
}

fn short_sender(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((name, _)) = trimmed.split_once('<') {
        let clean = name.trim().trim_matches('"');
        if !clean.is_empty() {
            return clean.to_string();
        }
    }
    if trimmed.is_empty() {
        "(Unknown sender)".to_string()
    } else {
        trimmed.to_string()
    }
}

fn short_email_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // ISO-8601 from Microsoft Graph: "2026-12-16T23:15:11Z" -> "2026-12-16"
    if let Some((date_part, _)) = trimmed.split_once('T') {
        if date_part.len() == 10 {
            return date_part.to_string();
        }
    }
    // RFC2822 from Gmail: "Wed, 16 Dec 2026 23:15:11 +0000" -> "16 Dec 23:15"
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() >= 5 && parts[0].ends_with(',') {
        let time = parts[4].get(..5).unwrap_or(parts[4]);
        return format!("{} {} {}", parts[1], parts[2], time);
    }
    trimmed.chars().take(16).collect()
}

fn human_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
