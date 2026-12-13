//! Native GPUI Mobile UI for VelumCode 2.0 Remote (Hermes Obsidian theme).
use crate::api::{
    ChatEntry, Client, MarketItem, PendingInteraction, ProjectItem, ReplayData, RoutineItem,
    SelfImproveView, SessionSummary,
};
use crate::bridge;
use crate::storage::{self, SavedConnection};
use crate::theme as c;
use gpui::prelude::*;
use gpui::{
    div, px, AnyElement, Context, FontWeight, SharedString, Stateful, Window,
};
use std::collections::{HashSet, VecDeque};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MONO: &str = "monospace";

#[derive(Clone, Copy, PartialEq, Eq)]
enum MobileTab {
    Chat,
    Sessions,
    Routines,
    Market,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveField {
    Url,
    Invite,
    DeviceName,
    Composer,
}

enum BgMsg {
    Connected {
        computer: String,
        device: String,
    },
    AuthFailed(String),
    PairClaimed {
        claim_id: String,
    },
    PairFinished {
        token: String,
        device: String,
    },
    PairStillPending,
    PairError(String),
    SessionsLoaded(Result<Vec<SessionSummary>, String>),
    ProjectsLoaded(Result<Vec<ProjectItem>, String>),
    SessionCreated(Result<String, String>),
    ReplayLoaded {
        session_id: String,
        result: Result<ReplayData, String>,
    },
    ActionResult(Result<String, String>),
    RoutinesLoaded(Result<(Vec<RoutineItem>, Vec<String>), String>),
    MarketLoaded(Result<Vec<MarketItem>, String>),
    SelfImproveLoaded(Result<SelfImproveView, String>),
}

pub struct MobileApp {
    tab: MobileTab,
    connected: bool,
    computer_name: String,
    device_name: String,
    client: Option<Client>,

    // Pair screen state
    url_input: String,
    invite_input: String,
    name_input: String,
    pairing_claim_id: Option<String>,
    pair_status: String,

    // Active input / IME bridge
    active_field: Option<ActiveField>,
    ime_queue: Arc<Mutex<VecDeque<String>>>,
    composer_input: String,

    // Remote data
    sessions: Vec<SessionSummary>,
    projects: Vec<ProjectItem>,
    active_session_id: Option<String>,
    replay: ReplayData,
    expanded_tools: HashSet<usize>,
    expanded_notepads: HashSet<String>,
    routines: Vec<RoutineItem>,
    routines_running: Vec<String>,
    market_items: Vec<MarketItem>,
    market_filter: Option<&'static str>,
    self_improve: SelfImproveView,

    // Feedback & async channel
    toast: Option<(String, bool)>,
    busy_label: Option<String>,
    rx: mpsc::Receiver<BgMsg>,
    tx: mpsc::Sender<BgMsg>,
    tick_counter: u64,
    _pump: gpui::Task<()>,
}

fn gen_claim_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("mclaim-{nanos:x}")
}

impl MobileApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (tx, rx) = mpsc::channel();
        let ime_queue = Arc::new(Mutex::new(VecDeque::new()));
        let ime_cb_q = ime_queue.clone();
        gpui_mobile::set_text_input_callback(Some(Box::new(move |text: &str| {
            if let Ok(mut q) = ime_cb_q.lock() {
                q.push_back(text.to_string());
            }
        })));

        let default_device = bridge::device_model_name();
        let saved = storage::load_connection();
        let (connected, client, url_input, device_name, computer_name, active_session_id) =
            if let Some(conn) = saved {
                let cli = Client::new(conn.base_url.clone(), conn.token.clone());
                (
                    true,
                    Some(cli),
                    conn.base_url,
                    if conn.device_name.is_empty() {
                        default_device.clone()
                    } else {
                        conn.device_name
                    },
                    conn.computer_name,
                    conn.last_session_id,
                )
            } else {
                (
                    false,
                    None,
                    "http://127.0.0.1:42891".to_string(),
                    default_device.clone(),
                    String::new(),
                    None,
                )
            };

        let pump = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(160))
                    .await;
                let keep_going = this.update(cx, |app, cx| {
                    app.on_tick(cx);
                });
                if keep_going.is_err() {
                    break;
                }
            }
        });

        let mut app = Self {
            tab: MobileTab::Chat,
            connected,
            computer_name,
            device_name: device_name.clone(),
            client,
            url_input,
            invite_input: String::new(),
            name_input: device_name,
            pairing_claim_id: None,
            pair_status: String::new(),
            active_field: None,
            ime_queue,
            composer_input: String::new(),
            sessions: Vec::new(),
            projects: Vec::new(),
            active_session_id,
            replay: ReplayData::default(),
            expanded_tools: HashSet::new(),
            expanded_notepads: HashSet::new(),
            routines: Vec::new(),
            routines_running: Vec::new(),
            market_items: Vec::new(),
            market_filter: None,
            self_improve: SelfImproveView::default(),
            toast: None,
            busy_label: None,
            rx,
            tx,
            tick_counter: 0,
            _pump: pump,
        };

        if app.connected {
            app.verify_and_refresh();
        }
        app
    }

    fn on_tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;

        // 1. Drain Android IME text input events
        let texts: Vec<String> = self
            .ime_queue
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for chunk in texts {
            dirty = true;
            self.apply_ime_text(&chunk);
        }

        // 2. Drain background HTTP results
        while let Ok(msg) = self.rx.try_recv() {
            dirty = true;
            self.handle_bg(msg);
        }

        // 3. Periodic polling (pairing finish check or live chat/session refresh)
        self.tick_counter = self.tick_counter.wrapping_add(1);
        if let Some(claim_id) = self.pairing_claim_id.clone() {
            if self.tick_counter % 8 == 0 {
                self.poll_pair_finish(claim_id);
            }
        } else if self.connected {
            let poll_every = if self.replay.running { 7 } else { 22 };
            if self.tick_counter % poll_every == 0 {
                match self.tab {
                    MobileTab::Chat => {
                        if let Some(sid) = self.active_session_id.clone() {
                            self.fetch_replay(sid);
                        } else {
                            self.fetch_sessions();
                        }
                    }
                    MobileTab::Sessions => self.fetch_sessions(),
                    MobileTab::Routines => self.fetch_routines(),
                    MobileTab::Market => {
                        self.fetch_self_improve();
                    }
                }
            }
        }

        if dirty {
            cx.notify();
        }
    }

    fn apply_ime_text(&mut self, chunk: &str) {
        let Some(field) = self.active_field else {
            return;
        };
        let target = match field {
            ActiveField::Url => &mut self.url_input,
            ActiveField::Invite => &mut self.invite_input,
            ActiveField::DeviceName => &mut self.name_input,
            ActiveField::Composer => &mut self.composer_input,
        };
        for ch in chunk.chars() {
            if ch == '\x08' {
                target.pop();
            } else if ch == '\r' {
                // ignore CR
            } else {
                target.push(ch);
            }
        }
    }

    fn focus_field(&mut self, field: ActiveField, cx: &mut Context<Self>) {
        self.active_field = Some(field);
        let kb = match field {
            ActiveField::Url => gpui_mobile::KeyboardType::URL,
            _ => gpui_mobile::KeyboardType::Default,
        };
        gpui_mobile::show_keyboard_with_type(kb);
        cx.notify();
    }

    fn blur_keyboard(&mut self, cx: &mut Context<Self>) {
        self.active_field = None;
        gpui_mobile::hide_keyboard();
        cx.notify();
    }

    fn handle_bg(&mut self, msg: BgMsg) {
        match msg {
            BgMsg::Connected { computer, device } => {
                self.connected = true;
                self.computer_name = computer.clone();
                self.device_name = device.clone();
                self.busy_label = None;
                if let Some(cli) = &self.client {
                    storage::save_connection(&SavedConnection {
                        base_url: cli.base_url.clone(),
                        token: cli.token.clone(),
                        device_name: device,
                        computer_name: computer,
                        last_session_id: self.active_session_id.clone(),
                    });
                }
                self.fetch_sessions();
                self.fetch_projects();
                self.fetch_routines();
                self.fetch_market();
                self.fetch_self_improve();
            }
            BgMsg::AuthFailed(err) => {
                self.busy_label = None;
                self.toast = Some((err, true));
            }
            BgMsg::PairClaimed { claim_id } => {
                self.pairing_claim_id = Some(claim_id.clone());
                self.pair_status =
                    "Request sent! Click Approve in VelumCode 2.0 on your desktop…".into();
                self.poll_pair_finish(claim_id);
            }
            BgMsg::PairFinished { token, device } => {
                self.pairing_claim_id = None;
                self.pair_status.clear();
                let base = storage::normalize_base_url(&self.url_input);
                let cli = Client::new(base.clone(), token.clone());
                self.client = Some(cli);
                self.connected = true;
                self.device_name = device.clone();
                storage::save_connection(&SavedConnection {
                    base_url: base,
                    token,
                    device_name: device,
                    computer_name: String::new(),
                    last_session_id: None,
                });
                self.toast = Some(("Paired with VelumCode desktop!".into(), false));
                self.tab = MobileTab::Chat;
                self.verify_and_refresh();
            }
            BgMsg::PairStillPending => {}
            BgMsg::PairError(err) => {
                self.pairing_claim_id = None;
                self.pair_status = err.clone();
                self.toast = Some((err, true));
            }
            BgMsg::SessionsLoaded(res) => {
                self.busy_label = None;
                match res {
                    Ok(list) => {
                        let pick = self
                            .active_session_id
                            .clone()
                            .filter(|id| list.iter().any(|s| &s.id == id))
                            .or_else(|| list.first().map(|s| s.id.clone()));
                        self.sessions = list;
                        if let Some(sid) = pick {
                            let changed = self.active_session_id.as_deref() != Some(sid.as_str());
                            self.active_session_id = Some(sid.clone());
                            if changed || self.replay.entries.is_empty() {
                                self.fetch_replay(sid);
                            }
                        }
                    }
                    Err(e) => self.toast = Some((e, true)),
                }
            }
            BgMsg::ProjectsLoaded(Ok(list)) => {
                self.projects = list;
            }
            BgMsg::ProjectsLoaded(Err(_)) => {}
            BgMsg::SessionCreated(res) => {
                self.busy_label = None;
                match res {
                    Ok(sid) => {
                        self.active_session_id = Some(sid.clone());
                        self.replay = ReplayData::default();
                        self.tab = MobileTab::Chat;
                        self.toast = Some(("New desktop conversation ready.".into(), false));
                        self.fetch_sessions();
                        self.fetch_replay(sid);
                    }
                    Err(e) => self.toast = Some((e, true)),
                }
            }
            BgMsg::ReplayLoaded { session_id, result } => {
                if self.active_session_id.as_deref() == Some(session_id.as_str()) {
                    if let Ok(data) = result {
                        self.replay = data;
                    }
                }
            }
            BgMsg::ActionResult(res) => {
                self.busy_label = None;
                match res {
                    Ok(msg) => {
                        if !msg.is_empty() {
                            self.toast = Some((msg, false));
                        }
                        if let Some(sid) = self.active_session_id.clone() {
                            self.fetch_replay(sid);
                        }
                        if self.tab == MobileTab::Routines {
                            self.fetch_routines();
                        } else if self.tab == MobileTab::Market {
                            self.fetch_market();
                            self.fetch_self_improve();
                        }
                    }
                    Err(e) => self.toast = Some((e, true)),
                }
            }
            BgMsg::RoutinesLoaded(Ok((items, running))) => {
                self.routines = items;
                self.routines_running = running;
            }
            BgMsg::RoutinesLoaded(Err(e)) => self.toast = Some((e, true)),
            BgMsg::MarketLoaded(Ok(items)) => {
                self.market_items = items;
            }
            BgMsg::MarketLoaded(Err(e)) => self.toast = Some((e, true)),
            BgMsg::SelfImproveLoaded(Ok(si)) => {
                self.self_improve = si;
            }
            BgMsg::SelfImproveLoaded(Err(_)) => {}
        }
    }

    fn verify_and_refresh(&mut self) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        self.busy_label = Some("Connecting…".into());
        let tx = self.tx.clone();
        std::thread::spawn(move || match cli.me() {
            Ok((computer, device)) => {
                let _ = tx.send(BgMsg::Connected { computer, device });
            }
            Err(e) => {
                let _ = tx.send(BgMsg::AuthFailed(e));
            }
        });
    }

    fn start_pairing(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        self.blur_keyboard(cx);
        let url = storage::normalize_base_url(&self.url_input);
        let invite = self.invite_input.trim().to_string();
        if url.is_empty() || invite.is_empty() {
            self.pair_status = "Enter both Desktop URL and Invitation Code (or tap Paste Invite).".into();
            cx.notify();
            return;
        }
        let name = if self.name_input.trim().is_empty() {
            bridge::device_model_name()
        } else {
            self.name_input.trim().to_string()
        };
        let claim_id = gen_claim_id();
        self.pair_status = "Sending pairing request…".into();
        let cli = Client::new(url, String::new());
        let tx = self.tx.clone();
        std::thread::spawn(move || match cli.pair_claim(&invite, &claim_id, &name) {
            Ok(_) => {
                let _ = tx.send(BgMsg::PairClaimed { claim_id });
            }
            Err(e) => {
                let _ = tx.send(BgMsg::PairError(e));
            }
        });
        cx.notify();
    }

    fn poll_pair_finish(&self, claim_id: String) {
        let url = storage::normalize_base_url(&self.url_input);
        if url.is_empty() {
            return;
        }
        let cli = Client::new(url, String::new());
        let tx = self.tx.clone();
        std::thread::spawn(move || match cli.pair_finish(&claim_id) {
            Ok(Some((token, device))) => {
                let _ = tx.send(BgMsg::PairFinished { token, device });
            }
            Ok(None) => {
                let _ = tx.send(BgMsg::PairStillPending);
            }
            Err(e) => {
                let _ = tx.send(BgMsg::PairError(e));
            }
        });
    }

    fn fetch_sessions(&self) {
        let Some(cli) = self.client.clone() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::SessionsLoaded(cli.sessions()));
        });
    }

    fn fetch_projects(&self) {
        let Some(cli) = self.client.clone() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ProjectsLoaded(cli.projects()));
        });
    }

    fn fetch_replay(&self, session_id: String) {
        let Some(cli) = self.client.clone() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.replay(&session_id);
            let _ = tx.send(BgMsg::ReplayLoaded {
                session_id,
                result: res,
            });
        });
    }

    fn fetch_routines(&self) {
        let Some(cli) = self.client.clone() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::RoutinesLoaded(cli.routines()));
        });
    }

    fn fetch_market(&self) {
        let Some(cli) = self.client.clone() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::MarketLoaded(cli.market()));
        });
    }

    fn fetch_self_improve(&self) {
        let Some(cli) = self.client.clone() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::SelfImproveLoaded(cli.self_improve()));
        });
    }

    fn send_or_steer(&mut self, steer: bool, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let text = self.composer_input.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(cli) = self.client.clone() else {
            return;
        };
        let Some(sid) = self.active_session_id.clone() else {
            self.toast = Some(("Select or create a session first.".into(), true));
            cx.notify();
            return;
        };
        self.composer_input.clear();
        self.blur_keyboard(cx);
        if steer {
            self.replay.entries.push(ChatEntry::Steer(text.clone()));
        } else {
            self.replay.entries.push(ChatEntry::User(text.clone()));
            self.replay.running = true;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = if steer {
                cli.steer(&sid, &text).map(|_| "Steering note injected.".into())
            } else {
                cli.send(&sid, &text).map(|_| String::new())
            };
            let _ = tx.send(BgMsg::ActionResult(res));
        });
        cx.notify();
    }

    fn stop_active(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.stop(&sid).map(|_| "Stop requested.".into());
            let _ = tx.send(BgMsg::ActionResult(res));
        });
        cx.notify();
    }

    fn respond_interaction(&mut self, req_id: String, choice_id: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli
                .respond_choice(&sid, &req_id, &choice_id)
                .map(|_| "Response sent.".into());
            let _ = tx.send(BgMsg::ActionResult(res));
        });
        cx.notify();
    }

    fn create_session_in(&mut self, workspace: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else { return };
        self.busy_label = Some("Opening desktop conversation…".into());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.new_session(&workspace, "codex");
            let _ = tx.send(BgMsg::SessionCreated(res));
        });
        cx.notify();
    }

    fn run_routine(&mut self, id: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ActionResult(cli.run_routine(&id)));
        });
        cx.notify();
    }

    fn install_market_item(&mut self, item_id: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else { return };
        let ws = self
            .sessions
            .iter()
            .find(|s| Some(&s.id) == self.active_session_id.as_ref())
            .map(|s| s.workspace.clone())
            .unwrap_or_default();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ActionResult(cli.market_install(&item_id, &ws)));
        });
        cx.notify();
    }

    fn trigger_reflect(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else { return };
        let mut excerpt = String::new();
        for entry in self.replay.entries.iter().rev().take(12).rev() {
            match entry {
                ChatEntry::User(t) => {
                    excerpt.push_str("USER:\n");
                    excerpt.push_str(t);
                    excerpt.push_str("\n\n");
                }
                ChatEntry::Assistant(t) => {
                    excerpt.push_str("ASSISTANT:\n");
                    excerpt.push_str(t);
                    excerpt.push_str("\n\n");
                }
                _ => {}
            }
        }
        let sid = self.active_session_id.clone().unwrap_or_else(|| "mobile".into());
        let ws = self
            .sessions
            .iter()
            .find(|s| s.id == sid)
            .map(|s| s.workspace.clone())
            .unwrap_or_default();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ActionResult(cli.self_improve_reflect(
                &sid, &ws, &excerpt,
            )));
        });
        cx.notify();
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        storage::clear_connection();
        self.connected = false;
        self.client = None;
        self.sessions.clear();
        self.replay = ReplayData::default();
        self.active_session_id = None;
        self.toast = Some(("Disconnected from desktop.".into(), false));
        cx.notify();
    }

    fn render_pair_screen(&self, cx: &mut Context<Self>) -> AnyElement {
        let field_box = |id: &'static str,
                         label: &'static str,
                         value: &str,
                         placeholder: &'static str,
                         target: ActiveField| {
            let focused = self.active_field == Some(target);
            let shown = if value.is_empty() {
                placeholder.to_string()
            } else if focused {
                format!("{value}▎")
            } else {
                value.to_string()
            };
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(c::text_subtle())
                        .child(label),
                )
                .child(
                    div()
                        .id(id)
                        .w_full()
                        .px(px(14.))
                        .py(px(12.))
                        .rounded(px(10.))
                        .bg(c::editor_dark())
                        .border_1()
                        .border_color(if focused { c::accent() } else { c::border_strong() })
                        .text_size(px(14.))
                        .text_color(if value.is_empty() {
                            c::text_subtle()
                        } else {
                            c::text()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.focus_field(target, cx);
                        }))
                        .child(shown),
                )
        };

        div()
            .id("pair-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(18.))
            .py(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .size(px(10.))
                                            .rounded_full()
                                            .bg(c::accent()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(22.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c::text())
                                            .child("VelumCode Mobile"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(c::text_muted())
                                    .child("Native GPUI remote client. Open Settings → Remote Access in VelumCode 2.0 on your PC, copy the invite link, and tap Paste Invite below."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id("btn-paste-invite")
                                    .flex_1()
                                    .py(px(11.))
                                    .rounded(px(10.))
                                    .bg(c::element_selected())
                                    .border_1()
                                    .border_color(c::accent())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c::accent())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        bridge::haptic_tap();
                                        if let Some(clip) = bridge::read_clipboard_text() {
                                            let (url, code) = storage::parse_invite_paste(&clip);
                                            if let Some(u) = url {
                                                this.url_input = u;
                                            }
                                            if let Some(code) = code {
                                                this.invite_input = code;
                                            }
                                            this.pair_status = "Pasted invite from clipboard.".into();
                                        } else {
                                            this.pair_status = "Clipboard is empty.".into();
                                        }
                                        cx.notify();
                                    }))
                                    .child("Paste Invite Link"),
                            )
                            .child(
                                div()
                                    .id("btn-usb-preset")
                                    .px(px(14.))
                                    .py(px(11.))
                                    .rounded(px(10.))
                                    .bg(c::surface())
                                    .border_1()
                                    .border_color(c::border_strong())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(13.))
                                    .text_color(c::text_muted())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.url_input = "http://127.0.0.1:42891".into();
                                        cx.notify();
                                    }))
                                    .child("USB Local"),
                            ),
                    )
                    .child(
                        div()
                            .p(px(16.))
                            .rounded(px(14.))
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .child(field_box(
                                "fld-url",
                                "Desktop Server URL (Tailscale / Cloudflare / USB / LAN)",
                                &self.url_input,
                                "https://your-pc.ts.net:42891",
                                ActiveField::Url,
                            ))
                            .child(field_box(
                                "fld-invite",
                                "Pairing Invitation Code",
                                &self.invite_input,
                                "Paste or type invitation code",
                                ActiveField::Invite,
                            ))
                            .child(field_box(
                                "fld-name",
                                "This Device Name",
                                &self.name_input,
                                "My Android Phone",
                                ActiveField::DeviceName,
                            ))
                            .child(
                                div()
                                    .id("btn-pair-go")
                                    .w_full()
                                    .py(px(13.))
                                    .rounded(px(10.))
                                    .bg(c::accent())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c::editor_dark())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_pairing(cx);
                                    }))
                                    .child(if self.pairing_claim_id.is_some() {
                                        "Waiting for Desktop Approval…"
                                    } else {
                                        "Pair with Desktop"
                                    }),
                            ),
                    )
                    .when(!self.pair_status.is_empty(), |el| {
                        el.child(
                            div()
                                .p(px(12.))
                                .rounded(px(10.))
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::accent())
                                .text_size(px(13.))
                                .text_color(c::text())
                                .child(self.pair_status.clone()),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_tool_card(
        &self,
        ix: usize,
        name: &str,
        target: &str,
        input: &str,
        detail: &str,
        status: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let low = name.to_ascii_lowercase();
        let is_edit = low.contains("patch")
            || low.contains("edit")
            || low.contains("write")
            || detail.contains("@@ ");
        let is_shell = low.contains("terminal")
            || low.contains("shell")
            || low.contains("bash")
            || low.contains("exec")
            || low.contains("run");
        let expanded = self.expanded_tools.contains(&ix);

        let (added, removed) = if is_edit {
            let mut a = 0usize;
            let mut r = 0usize;
            for line in detail.lines() {
                if line.starts_with('+') && !line.starts_with("+++") {
                    a += 1;
                } else if line.starts_with('-') && !line.starts_with("---") {
                    r += 1;
                }
            }
            (a, r)
        } else {
            (0, 0)
        };

        let dot_color = match status {
            "running" => c::accent(),
            "failed" | "error" | "denied" => c::red(),
            _ => c::green(),
        };

        let mut card = div()
            .w_full()
            .rounded(px(10.))
            .bg(c::surface())
            .border_1()
            .border_color(if status == "running" {
                c::accent()
            } else {
                c::border()
            })
            .overflow_hidden()
            .child(
                div()
                    .id(("m-tool-hdr", ix))
                    .w_full()
                    .px(px(11.))
                    .py(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        bridge::haptic_tap();
                        if !this.expanded_tools.remove(&ix) {
                            this.expanded_tools.insert(ix);
                        }
                        cx.notify();
                    }))
                    .child(div().size(px(7.)).rounded_full().bg(dot_color))
                    .when(is_edit || is_shell, |row| {
                        row.child(
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .bg(c::editor_dark())
                                .font_family(MONO)
                                .text_size(px(10.))
                                .text_color(if is_edit { c::accent() } else { c::purple() })
                                .child(if is_edit { "EDIT" } else { "SHELL" }),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(MONO)
                            .text_size(px(12.))
                            .text_color(c::text())
                            .child(if target.is_empty() {
                                name.to_string()
                            } else {
                                format!("{name}  {target}")
                            }),
                    )
                    .when(added > 0, |row| {
                        row.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(c::green_tint())
                                .font_family(MONO)
                                .text_size(px(10.))
                                .text_color(c::green())
                                .child(format!("+{added}")),
                        )
                    })
                    .when(removed > 0, |row| {
                        row.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(c::red_tint())
                                .font_family(MONO)
                                .text_size(px(10.))
                                .text_color(c::red())
                                .child(format!("-{removed}")),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(c::text_subtle())
                            .child(if expanded { "▾" } else { "▸" }),
                    ),
            );

        // Show compact 5-line Hermes-style diff preview for edits, or full shell/diff when expanded
        let show_body = expanded || (is_edit && !detail.is_empty());
        if show_body {
            let limit = if expanded { 80 } else { 5 };
            let mut body = div()
                .w_full()
                .bg(c::editor_dark())
                .border_t_1()
                .border_color(c::border())
                .py(px(6.))
                .flex()
                .flex_col()
                .font_family(MONO)
                .text_size(px(11.));

            if is_shell && !target.is_empty() {
                body = body.child(
                    div()
                        .w_full()
                        .px(px(10.))
                        .pb(px(5.))
                        .flex()
                        .gap(px(6.))
                        .child(div().text_color(c::accent()).child("$"))
                        .child(div().flex_1().text_color(c::text()).child(target.to_string())),
                );
            }

            let src = if !detail.is_empty() { detail } else { input };
            for line in src.lines().take(limit) {
                if is_edit && (line.starts_with("+++") || line.starts_with("---")) {
                    continue;
                }
                if is_edit && line.starts_with("@@") {
                    body = body.child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .py(px(2.))
                            .bg(c::surface())
                            .text_color(c::accent())
                            .child(line.to_string()),
                    );
                } else if is_edit && line.starts_with('+') {
                    body = body.child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .bg(c::green_tint())
                            .text_color(c::green())
                            .child(line.to_string()),
                    );
                } else if is_edit && line.starts_with('-') {
                    body = body.child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .bg(c::red_tint())
                            .text_color(c::red())
                            .child(line.to_string()),
                    );
                } else {
                    let low_line = line.to_ascii_lowercase();
                    let col = if low_line.contains("error[") || low_line.contains("failed") {
                        c::red()
                    } else if low_line.contains("warning:") {
                        c::yellow()
                    } else if low_line.contains("test result: ok") || low_line.ends_with("... ok") {
                        c::green()
                    } else {
                        c::text_muted()
                    };
                    body = body.child(div().w_full().px(px(10.)).text_color(col).child(line.to_string()));
                }
            }
            card = card.child(body);
        }

        card.into_any_element()
    }

    fn render_chat_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut feed = div()
            .id("mobile-chat-feed")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(10.));

        if self.replay.entries.is_empty() {
            feed = feed.child(
                div()
                    .mt(px(36.))
                    .p(px(18.))
                    .rounded(px(14.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::border())
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c::text())
                            .child("What are we building today?"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(c::text_muted())
                            .child("Send a prompt to your desktop VelumCode session, steer active turns mid-flight, or review code edits right here."),
                    ),
            );
        } else {
            for (ix, entry) in self.replay.entries.iter().enumerate() {
                match entry {
                    ChatEntry::User(text) => {
                        feed = feed.child(
                            div()
                                .w_full()
                                .px(px(13.))
                                .py(px(10.))
                                .rounded(px(12.))
                                .bg(c::elevated())
                                .border_1()
                                .border_color(c::border_strong())
                                .border_l_2()
                                .text_size(px(14.))
                                .text_color(c::text())
                                .child(text.clone()),
                        );
                    }
                    ChatEntry::Steer(text) => {
                        feed = feed.child(
                            div()
                                .w_full()
                                .px(px(12.))
                                .py(px(8.))
                                .rounded(px(10.))
                                .bg(c::element_selected())
                                .border_1()
                                .border_color(c::accent())
                                .text_size(px(13.))
                                .text_color(c::accent())
                                .child(format!("↳ Steered: {text}")),
                        );
                    }
                    ChatEntry::Assistant(text) => {
                        feed = feed.child(
                            div()
                                .w_full()
                                .px(px(4.))
                                .py(px(2.))
                                .text_size(px(14.))
                                .text_color(c::text())
                                .child(text.clone()),
                        );
                    }
                    ChatEntry::Thinking(text) => {
                        let preview: String = text.chars().take(180).collect();
                        feed = feed.child(
                            div()
                                .w_full()
                                .pl(px(10.))
                                .pr(px(8.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .bg(c::surface())
                                .border_l_2()
                                .border_color(c::purple())
                                .text_size(px(12.))
                                .text_color(c::text_subtle())
                                .child(format!("Reasoning: {preview}")),
                        );
                    }
                    ChatEntry::Tool {
                        name,
                        target,
                        input,
                        detail,
                        status,
                        ..
                    } => {
                        feed = feed.child(
                            self.render_tool_card(ix, name, target, input, detail, status, cx),
                        );
                    }
                    ChatEntry::Notice { text, error } => {
                        feed = feed.child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .py(px(7.))
                                .rounded(px(8.))
                                .bg(if *error { c::red_tint() } else { c::surface() })
                                .border_1()
                                .border_color(if *error { c::red() } else { c::border() })
                                .text_size(px(12.))
                                .text_color(if *error { c::red() } else { c::text_muted() })
                                .child(text.clone()),
                        );
                    }
                }
            }
        }

        // Pending desktop approvals / clarify cards
        for (pi, req) in self.replay.pending.iter().enumerate() {
            feed = feed.child(self.render_interaction_card(pi, req, cx));
        }

        let focused = self.active_field == Some(ActiveField::Composer);
        let composer_shown = if self.composer_input.is_empty() {
            if self.replay.running {
                "Type a steering note to guide this turn…".to_string()
            } else {
                "Message your VelumCode agent…".to_string()
            }
        } else if focused {
            format!("{}▎", self.composer_input)
        } else {
            self.composer_input.clone()
        };

        let composer = div()
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .bg(c::bg())
            .border_t_1()
            .border_color(c::border())
            .child(
                div()
                    .w_full()
                    .p(px(10.))
                    .rounded(px(14.))
                    .bg(c::elevated())
                    .border_1()
                    .border_color(if focused { c::accent() } else { c::border_strong() })
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("m-composer-input")
                            .w_full()
                            .min_h(px(36.))
                            .px(px(4.))
                            .py(px(2.))
                            .text_size(px(14.))
                            .text_color(if self.composer_input.is_empty() {
                                c::text_subtle()
                            } else {
                                c::text()
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.focus_field(ActiveField::Composer, cx);
                            }))
                            .child(composer_shown),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .when(focused, |row| {
                                        row.child(
                                            div()
                                                .id("m-kb-hide")
                                                .px(px(10.))
                                                .py(px(6.))
                                                .rounded(px(8.))
                                                .bg(c::surface())
                                                .text_size(px(12.))
                                                .text_color(c::text_subtle())
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.blur_keyboard(cx);
                                                }))
                                                .child("Hide KB"),
                                        )
                                    })
                                    .when(self.replay.running, |row| {
                                        row.child(
                                            div()
                                                .id("m-stop-btn")
                                                .px(px(12.))
                                                .py(px(6.))
                                                .rounded(px(8.))
                                                .bg(c::red_tint())
                                                .border_1()
                                                .border_color(c::red())
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c::red())
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.stop_active(cx);
                                                }))
                                                .child("Stop"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .when(self.replay.running, |row| {
                                        row.child(
                                            div()
                                                .id("m-steer-btn")
                                                .px(px(14.))
                                                .py(px(7.))
                                                .rounded(px(9.))
                                                .bg(c::element_selected())
                                                .border_1()
                                                .border_color(c::accent())
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c::accent())
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.send_or_steer(true, cx);
                                                }))
                                                .child("Steer"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("m-send-btn")
                                            .px(px(16.))
                                            .py(px(7.))
                                            .rounded(px(9.))
                                            .bg(c::accent())
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c::editor_dark())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.send_or_steer(false, cx);
                                            }))
                                            .child("Send"),
                                    ),
                            ),
                    ),
            );

        div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(feed)
            .child(composer)
            .into_any_element()
    }

    fn render_interaction_card(
        &self,
        pi: usize,
        req: &PendingInteraction,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let req_id = req.id.clone();
        div()
            .w_full()
            .p(px(12.))
            .rounded(px(12.))
            .bg(c::element_selected())
            .border_1()
            .border_color(c::accent())
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c::accent())
                    .child(req.title.clone()),
            )
            .when(!req.detail.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(c::text_muted())
                        .child(req.detail.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(req.choices.iter().enumerate().map(|(ci, (cid, lbl))| {
                        let rid = req_id.clone();
                        let cid = cid.clone();
                        div()
                            .id(("m-choice", pi * 16 + ci))
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(8.))
                            .bg(if ci == 0 { c::accent() } else { c::surface() })
                            .border_1()
                            .border_color(if ci == 0 { c::accent() } else { c::border_strong() })
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if ci == 0 { c::editor_dark() } else { c::text() })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.respond_interaction(rid.clone(), cid.clone(), cx);
                            }))
                            .child(lbl.clone())
                    })),
            )
            .into_any_element()
    }

    fn render_sessions_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("m-sessions-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c::text_subtle())
                    .child(format!("ACTIVE CONVERSATIONS ({})", self.sessions.len())),
            )
            .children(self.sessions.iter().enumerate().map(|(ix, s)| {
                let active = self.active_session_id.as_deref() == Some(s.id.as_str());
                let sid = s.id.clone();
                let folder = s
                    .workspace
                    .trim_end_matches(['\\', '/'])
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(&s.workspace)
                    .to_string();
                div()
                    .id(("m-sess", ix))
                    .w_full()
                    .p(px(13.))
                    .rounded(px(12.))
                    .bg(if active { c::element_selected() } else { c::surface() })
                    .border_1()
                    .border_color(if active { c::accent() } else { c::border() })
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        bridge::haptic_tap();
                        this.active_session_id = Some(sid.clone());
                        this.tab = MobileTab::Chat;
                        this.fetch_replay(sid.clone());
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c::text())
                                    .child(if s.title.is_empty() {
                                        folder.clone()
                                    } else {
                                        s.title.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(if s.running { c::accent() } else { c::green() }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c::text_subtle())
                            .child(format!("{} · {} · {} events", s.provider, folder, s.count)),
                    )
            }))
            .when(!self.projects.is_empty(), |col| {
                col.child(
                    div()
                        .pt(px(8.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(c::text_subtle())
                        .child("START NEW CHAT IN PROJECT"),
                )
                .children(self.projects.iter().take(10).enumerate().map(|(ix, p)| {
                    let path = p.path.clone();
                    div()
                        .id(("m-proj", ix))
                        .w_full()
                        .px(px(13.))
                        .py(px(11.))
                        .rounded(px(10.))
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .flex()
                        .items_center()
                        .justify_between()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.create_session_in(path.clone(), cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c::text())
                                        .child(p.name.clone()),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(11.))
                                        .text_color(c::text_subtle())
                                        .child(p.path.clone()),
                                ),
                        )
                        .child(
                            div()
                                .px(px(10.))
                                .py(px(5.))
                                .rounded(px(8.))
                                .bg(c::element())
                                .text_size(px(12.))
                                .text_color(c::accent())
                                .child("+ Open"),
                        )
                }))
            })
            .into_any_element()
    }

    fn render_routines_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("m-routines-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c::text_subtle())
                    .child(format!("SCHEDULED ROUTINES ({})", self.routines.len())),
            )
            .when(self.routines.is_empty(), |col| {
                col.child(
                    div()
                        .p(px(16.))
                        .rounded(px(12.))
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .text_size(px(13.))
                        .text_color(c::text_muted())
                        .child("No Routines installed yet. Open the Market tab to 1-tap install a Routine Blueprint!"),
                )
            })
            .children(self.routines.iter().enumerate().map(|(ix, r)| {
                let running = self.routines_running.iter().any(|id| id == &r.id);
                let note_open = self.expanded_notepads.contains(&r.id);
                let rid_run = r.id.clone();
                let rid_note = r.id.clone();
                div()
                    .w_full()
                    .p(px(13.))
                    .rounded(px(12.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(if running { c::accent() } else { c::border() })
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c::text())
                                            .child(r.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(11.))
                                            .text_color(c::accent())
                                            .child(format!("{} · {} runs", r.cron, r.run_count)),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("m-rtn-run", ix))
                                    .px(px(12.))
                                    .py(px(7.))
                                    .rounded(px(8.))
                                    .bg(if running { c::element() } else { c::accent() })
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if running {
                                        c::text_subtle()
                                    } else {
                                        c::editor_dark()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !running {
                                            this.run_routine(rid_run.clone(), cx);
                                        }
                                    }))
                                    .child(if running { "Running…" } else { "Run Now" }),
                            ),
                    )
                    .when(!r.description.is_empty(), |card| {
                        card.child(
                            div()
                                .text_size(px(12.))
                                .text_color(c::text_muted())
                                .child(r.description.clone()),
                        )
                    })
                    .child(
                        div()
                            .id(("m-rtn-note", ix))
                            .text_size(px(12.))
                            .text_color(c::text_subtle())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.expanded_notepads.remove(&rid_note) {
                                    this.expanded_notepads.insert(rid_note.clone());
                                }
                                cx.notify();
                            }))
                            .child(if note_open {
                                "▾ Hide Persistent Notepad"
                            } else {
                                "▸ View Persistent Notepad"
                            }),
                    )
                    .when(note_open, |card| {
                        card.child(
                            div()
                                .p(px(10.))
                                .rounded(px(8.))
                                .bg(c::editor_dark())
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(c::text_muted())
                                .child(if r.notepad.trim().is_empty() {
                                    "Notepad empty — populated across runs.".to_string()
                                } else {
                                    r.notepad.clone()
                                }),
                        )
                    })
            }))
            .into_any_element()
    }

    fn render_market_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let si = &self.self_improve;
        let reflecting = !si.reflecting_sessions.is_empty();
        let filter = self.market_filter;
        let chip = |id: &'static str, label: &'static str, kind: Option<&'static str>| {
            let active = filter == kind;
            div()
                .id(id)
                .px(px(11.))
                .py(px(6.))
                .rounded_full()
                .bg(if active { c::accent() } else { c::surface() })
                .border_1()
                .border_color(if active { c::accent() } else { c::border() })
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if active { c::editor_dark() } else { c::text_muted() })
                .on_click(cx.listener(move |this, _, _, cx| {
                    bridge::haptic_tap();
                    this.market_filter = kind;
                    cx.notify();
                }))
                .child(label)
        };

        let filtered: Vec<&MarketItem> = self
            .market_items
            .iter()
            .filter(|i| filter.is_none_or(|f| i.kind.eq_ignore_ascii_case(f)))
            .collect();

        div()
            .id("m-market-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(12.))
            // Self-Improvement Loop Card
            .child(
                div()
                    .w_full()
                    .p(px(13.))
                    .rounded(px(12.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(if reflecting { c::accent() } else { c::border() })
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c::text())
                                    .child("Self-Improvement Loop"),
                            )
                            .child(
                                div()
                                    .id("m-si-reflect")
                                    .px(px(11.))
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .bg(c::accent())
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c::editor_dark())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_reflect(cx);
                                    }))
                                    .child(if reflecting {
                                        "Reflecting…"
                                    } else {
                                        "Reflect & Learn"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c::text_muted())
                            .child(format!(
                                "{} skills evolved · {} memories · {} reflections",
                                si.stats.skills_created + si.stats.skills_patched,
                                si.stats.memories_updated,
                                si.stats.reflections_run
                            )),
                    )
                    .children(si.events.iter().take(3).map(|ev| {
                        div()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(c::text_subtle())
                            .child(format!("[{}] {}", ev.kind, ev.summary))
                    })),
            )
            // Velum Market Filters
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(chip("mf-all", "All", None))
                    .child(chip("mf-skill", "Skills", Some("skill")))
                    .child(chip("mf-rtn", "Routines", Some("routine")))
                    .child(chip("mf-bot", "Bots", Some("bot")))
                    .child(chip("mf-pre", "Presets", Some("preset"))),
            )
            // Market Items
            .children(filtered.into_iter().enumerate().map(|(ix, item)| {
                let item_id = item.id.clone();
                div()
                    .w_full()
                    .p(px(13.))
                    .rounded(px(12.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(if item.installed { c::green() } else { c::border() })
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .px(px(7.))
                                            .py(px(2.))
                                            .rounded_full()
                                            .bg(c::editor_dark())
                                            .text_size(px(10.))
                                            .text_color(c::accent())
                                            .child(item.badge.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c::text())
                                            .child(item.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("m-mkt-inst", ix))
                                    .px(px(11.))
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .bg(if item.installed {
                                        c::element()
                                    } else {
                                        c::accent()
                                    })
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if item.installed {
                                        c::green()
                                    } else {
                                        c::editor_dark()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.install_market_item(item_id.clone(), cx);
                                    }))
                                    .child(if item.installed { "Installed" } else { "Install" }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c::text_muted())
                            .child(item.tagline.clone()),
                    )
            }))
            // Disconnect button
            .child(
                div()
                    .pt(px(8.))
                    .child(
                        div()
                            .id("m-disconnect")
                            .w_full()
                            .py(px(11.))
                            .rounded(px(10.))
                            .bg(c::red_tint())
                            .border_1()
                            .border_color(c::red())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c::red())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.disconnect(cx);
                            }))
                            .child("Disconnect / Pair Another Desktop"),
                    ),
            )
            .into_any_element()
    }
}

impl Render for MobileApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (safe_top, _safe_right, safe_bottom, _safe_left) = gpui_mobile::safe_area_insets();
        let top_pad = safe_top.max(28.0);
        let kb_h = gpui_mobile::keyboard_height();
        let bottom_pad = if kb_h > 40.0 { kb_h } else { safe_bottom.max(12.0) };

        let active_title: SharedString = if !self.connected {
            "Pair Desktop".into()
        } else {
            self.sessions
                .iter()
                .find(|s| Some(&s.id) == self.active_session_id.as_ref())
                .map(|s| {
                    if s.title.is_empty() {
                        s.workspace
                            .trim_end_matches(['\\', '/'])
                            .rsplit(['\\', '/'])
                            .next()
                            .unwrap_or("VelumCode")
                            .to_string()
                    } else {
                        s.title.clone()
                    }
                })
                .unwrap_or_else(|| {
                    if self.computer_name.is_empty() {
                        "VelumCode".into()
                    } else {
                        self.computer_name.clone()
                    }
                })
                .into()
        };

        let header = div()
            .w_full()
            .pt(px(top_pad))
            .pb(px(10.))
            .px(px(14.))
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(if !self.connected {
                                c::text_subtle()
                            } else if self.replay.running {
                                c::accent()
                            } else {
                                c::green()
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(16.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c::text())
                            .child(active_title),
                    ),
            )
            .when(self.connected, |row| {
                row.child(
                    div()
                        .id("m-refresh-btn")
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(8.))
                        .bg(c::element())
                        .text_size(px(12.))
                        .text_color(c::text_muted())
                        .on_click(cx.listener(|this, _, _, cx| {
                            bridge::haptic_tap();
                            this.fetch_sessions();
                            if let Some(sid) = this.active_session_id.clone() {
                                this.fetch_replay(sid);
                            }
                            this.fetch_routines();
                            this.fetch_market();
                            this.fetch_self_improve();
                            cx.notify();
                        }))
                        .child(if self.replay.running {
                            "Running ●"
                        } else {
                            "Refresh"
                        }),
                )
            });

        let body: AnyElement = if !self.connected {
            self.render_pair_screen(cx)
        } else {
            match self.tab {
                MobileTab::Chat => self.render_chat_tab(cx),
                MobileTab::Sessions => self.render_sessions_tab(cx),
                MobileTab::Routines => self.render_routines_tab(cx),
                MobileTab::Market => self.render_market_tab(cx),
            }
        };

        let nav_btn = |id: &'static str, label: &'static str, target: MobileTab| -> Stateful<gpui::Div> {
            let active = self.tab == target;
            div()
                .id(id)
                .flex_1()
                .py(px(10.))
                .rounded(px(10.))
                .bg(if active { c::element_selected() } else { c::surface() })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .font_weight(if active {
                    FontWeight::BOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active { c::accent() } else { c::text_muted() })
                .on_click(cx.listener(move |this, _, _, cx| {
                    bridge::haptic_tap();
                    this.blur_keyboard(cx);
                    this.tab = target;
                    match target {
                        MobileTab::Chat => {
                            if let Some(sid) = this.active_session_id.clone() {
                                this.fetch_replay(sid);
                            }
                        }
                        MobileTab::Sessions => {
                            this.fetch_sessions();
                            this.fetch_projects();
                        }
                        MobileTab::Routines => this.fetch_routines(),
                        MobileTab::Market => {
                            this.fetch_market();
                            this.fetch_self_improve();
                        }
                    }
                    cx.notify();
                }))
                .child(label)
        };

        let mut root = div()
            .size_full()
            .bg(c::bg())
            .flex()
            .flex_col()
            .child(header);

        if let Some((msg, is_err)) = &self.toast {
            root = root.child(
                div()
                    .id("m-toast")
                    .w_full()
                    .px(px(14.))
                    .py(px(7.))
                    .bg(if *is_err { c::red_tint() } else { c::element_selected() })
                    .border_b_1()
                    .border_color(if *is_err { c::red() } else { c::accent() })
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.))
                    .text_color(if *is_err { c::red() } else { c::accent() })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toast = None;
                        cx.notify();
                    }))
                    .child(msg.clone())
                    .child("×"),
            );
        }

        if let Some(lbl) = &self.busy_label {
            root = root.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(5.))
                    .bg(c::editor_dark())
                    .text_size(px(11.))
                    .text_color(c::text_subtle())
                    .child(lbl.clone()),
            );
        }

        root = root.child(body);

        if self.connected && kb_h < 40.0 {
            root = root.child(
                div()
                    .w_full()
                    .px(px(8.))
                    .pt(px(6.))
                    .pb(px(bottom_pad))
                    .bg(c::surface())
                    .border_t_1()
                    .border_color(c::border())
                    .flex()
                    .gap(px(6.))
                    .child(nav_btn("nav-chat", "Chat", MobileTab::Chat))
                    .child(nav_btn("nav-sessions", "Sessions", MobileTab::Sessions))
                    .child(nav_btn("nav-routines", "Routines", MobileTab::Routines))
                    .child(nav_btn("nav-market", "Market", MobileTab::Market)),
            );
        } else {
            root = root.child(div().w_full().h(px(bottom_pad)).bg(c::bg()));
        }

        root
    }
}
