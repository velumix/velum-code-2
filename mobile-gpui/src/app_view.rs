//! Native GPUI Desktop-Mirror Mobile UI for VelumCode 2.0 Remote.
//!
//! Pure `gpui` 0.3.12 primitives only (zero `gpui-component` dependency).
//! Implements the 5-tab Desktop-Mirror shell (`Home`, `Chat`, `Beads`, `Code`,
//! `More`), live 5-theme switcher, Tailscale QR deep-link auto-pairing,
//! Markdown + Hermes diff transcript, Beads Mission Control & Convoy runner,
//! remote Git/Terminal/Diagnostics workstation, Routines, and Velum Market.
use crate::api::{
    BeadsRemoteView, ChatEntry, Client, DiagnosticItem, GitFileItem, GitStateView, MarketItem,
    MeInfo, ModelChoice, PendingInteraction, ProjectItem, ReplayData, RoutineItem, SelfImproveView,
    SessionSummary, TerminalView, UsbBootstrapInfo, UsbPairBootstrap,
};
use crate::bridge;
use crate::markdown;
use crate::motion;
use crate::storage::{
    self, DEFAULT_LAN_HINT, DEFAULT_TAILSCALE_HINT, DEFAULT_USB_URL, SavedConnection,
};
use crate::theme::{self as c, AppTheme};
use crate::ui::{self, MONO};
use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, Hsla, SharedString, Stateful, Window, div, px};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PROVIDERS: &[(&str, &str)] = &[
    ("codex", "Codex"),
    ("claude", "Claude"),
    ("antigravity", "Antigravity"),
    ("muse", "Muse"),
    ("hermes", "Hermes"),
];

const DISPATCH_TARGETS: &[(&str, &str)] = &[
    ("@all", "@all"),
    ("@orchestrator", "@orchestrator"),
    ("@workhorse", "@workhorse"),
    ("@specialist", "@specialist"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum MobileTab {
    Home,
    Chat,
    Beads,
    Code,
    More,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BeadsSubTab {
    Queue,
    Convoy,
    Mail,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BeadsFilter {
    Ready,
    InProgress,
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeSubTab {
    Git,
    Terminal,
    Problems,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MoreSubTab {
    Settings,
    Routines,
    Market,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveField {
    Url,
    Invite,
    DeviceName,
    Composer,
    NewBeadTitle,
    HandoffNote,
    ConvoyDispatch,
    GitCommitMsg,
    TerminalCmd,
}

#[derive(Clone, Debug)]
struct HandoffDraft {
    bead_id: String,
    bead_title: String,
    to_agent: String,
    to_role: String,
    note: String,
}

enum BgMsg {
    Connected(MeInfo),
    AuthFailed(String),
    UsbDetected(Option<UsbBootstrapInfo>),
    UsbPairBootstrapped(Result<UsbPairBootstrap, String>),
    PairClaimed {
        claim_id: String,
        active_url: String,
        used_fallback: bool,
    },
    PairFinished {
        token: String,
        device: String,
    },
    PairStillPending,
    PairError(String),
    TransportSwitched {
        new_url: String,
        info: MeInfo,
    },
    SessionsLoaded(Result<Vec<SessionSummary>, String>),
    ProjectsLoaded(Result<Vec<ProjectItem>, String>),
    SessionCreated(Result<String, String>),
    ReplayLoaded {
        session_id: String,
        result: Result<ReplayData, String>,
    },
    ModelsLoaded {
        provider: String,
        result: Result<Vec<ModelChoice>, String>,
    },
    BeadsLoaded(Result<BeadsRemoteView, String>),
    GitStateLoaded(Result<GitStateView, String>),
    GitDiffLoaded {
        path: String,
        staged: bool,
        result: Result<String, String>,
    },
    TerminalLoaded(Result<TerminalView, String>),
    DiagnosticsLoaded(Result<Vec<DiagnosticItem>, String>),
    ActionResult(Result<String, String>),
    RoutinesLoaded(Result<(Vec<RoutineItem>, Vec<String>), String>),
    MarketLoaded(Result<Vec<MarketItem>, String>),
    SelfImproveLoaded(Result<SelfImproveView, String>),
}

pub struct MobileApp {
    tab: MobileTab,
    beads_sub: BeadsSubTab,
    beads_filter: BeadsFilter,
    code_sub: CodeSubTab,
    more_sub: MoreSubTab,

    connected: bool,
    full_control: bool,
    computer_name: String,
    device_name: String,
    client: Option<Client>,
    tailscale_url: Option<String>,
    usb_url: Option<String>,
    usb_detected: Option<UsbBootstrapInfo>,
    fallback_usb_url: Option<String>,

    // Pair screen state
    url_input: String,
    invite_input: String,
    name_input: String,
    pairing_claim_id: Option<String>,
    pair_status: String,

    // Active IME input bridge
    active_field: Option<ActiveField>,
    ime_queue: Arc<Mutex<VecDeque<String>>>,
    composer_input: String,
    new_bead_input: String,
    convoy_dispatch_input: String,
    convoy_dispatch_target: &'static str,
    git_commit_input: String,
    terminal_cmd_input: String,

    // Inline sheets / pickers
    session_sheet_open: bool,
    new_session_provider: &'static str,
    model_sheet_open: bool,
    available_models: Vec<ModelChoice>,
    models_provider: String,
    selected_model: Option<String>,
    handoff_draft: Option<HandoffDraft>,

    // Remote data
    sessions: Vec<SessionSummary>,
    projects: Vec<ProjectItem>,
    active_session_id: Option<String>,
    replay: ReplayData,
    expanded_tools: HashSet<usize>,
    expanded_notepads: HashSet<String>,

    beads: Option<BeadsRemoteView>,
    git_state: Option<GitStateView>,
    selected_diff: Option<(String, bool, String)>,
    terminal: TerminalView,
    diagnostics: Vec<DiagnosticItem>,

    routines: Vec<RoutineItem>,
    routines_running: Vec<String>,
    market_items: Vec<MarketItem>,
    market_filter: Option<&'static str>,
    self_improve: SelfImproveView,

    // Feedback & background worker channel
    toast: Option<(String, bool)>,
    busy_label: Option<String>,
    rx: mpsc::Receiver<BgMsg>,
    tx: mpsc::Sender<BgMsg>,
    tick_counter: u64,
    _pump: gpui::Task<()>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Gamified Home Telemetry & Beads Snapshot Helpers
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RankTier {
    Initiate,
    Beadsmith,
    Vanguard,
    Architect,
    TriadWarden,
    BeadSovereign,
}

impl RankTier {
    const ALL: [Self; 6] = [
        Self::Initiate,
        Self::Beadsmith,
        Self::Vanguard,
        Self::Architect,
        Self::TriadWarden,
        Self::BeadSovereign,
    ];

    const fn roman(self) -> &'static str {
        match self {
            Self::Initiate => "TIER I",
            Self::Beadsmith => "TIER II",
            Self::Vanguard => "TIER III",
            Self::Architect => "TIER IV",
            Self::TriadWarden => "TIER V",
            Self::BeadSovereign => "TIER VI",
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Initiate => "Initiate",
            Self::Beadsmith => "Beadsmith",
            Self::Vanguard => "Vanguard",
            Self::Architect => "Architect",
            Self::TriadWarden => "Triad Warden",
            Self::BeadSovereign => "Bead Sovereign",
        }
    }

    const fn min_xp(self) -> u64 {
        match self {
            Self::Initiate => 0,
            Self::Beadsmith => 600,
            Self::Vanguard => 1_800,
            Self::Architect => 3_600,
            Self::TriadWarden => 6_400,
            Self::BeadSovereign => 10_500,
        }
    }

    const fn next(self) -> Option<Self> {
        match self {
            Self::Initiate => Some(Self::Beadsmith),
            Self::Beadsmith => Some(Self::Vanguard),
            Self::Vanguard => Some(Self::Architect),
            Self::Architect => Some(Self::TriadWarden),
            Self::TriadWarden => Some(Self::BeadSovereign),
            Self::BeadSovereign => None,
        }
    }

    fn accent(self) -> Hsla {
        match self {
            Self::Initiate => c::text_muted(),
            Self::Beadsmith => c::green(),
            Self::Vanguard => c::accent(),
            Self::Architect => c::purple(),
            Self::TriadWarden => c::yellow(),
            Self::BeadSovereign => c::accent(),
        }
    }

    fn from_xp(xp: u64) -> Self {
        for &tier in Self::ALL.iter().rev() {
            if xp >= tier.min_xp() {
                return tier;
            }
        }
        Self::Initiate
    }
}

struct TriadSeatCard {
    role: &'static str,
    callsign: &'static str,
    provider: String,
    accent: Hsla,
    active_bead: Option<String>,
    phase: Option<String>,
    active_tool: Option<String>,
    is_live: bool,
    closed_count: usize,
}

struct HomeTelemetry {
    tier: RankTier,
    total_xp: u64,
    tier_ratio: f32,
    xp_to_next: u64,
    next_title: Option<&'static str>,
    shipped: usize,
    in_progress: usize,
    ready: usize,
    total: usize,
    completion_pct: u32,
    compliance_pct: u32,
    unread_mail: usize,
    convoy_running: bool,
    convoy_paused: bool,
    convoy_active: usize,
    convoy_completed: usize,
    triad: [TriadSeatCard; 3],
}

fn str_field<'a>(v: &'a Value, camel: &str, snake: &str) -> Option<&'a str> {
    v.get(camel)
        .and_then(Value::as_str)
        .or_else(|| v.get(snake).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
}

fn u64_field(v: &Value, camel: &str, snake: &str) -> u64 {
    v.get(camel)
        .and_then(Value::as_u64)
        .or_else(|| v.get(snake).and_then(Value::as_u64))
        .unwrap_or(0)
}

fn bool_field(v: &Value, camel: &str, snake: &str) -> bool {
    v.get(camel)
        .and_then(Value::as_bool)
        .or_else(|| v.get(snake).and_then(Value::as_bool))
        .unwrap_or(false)
}

fn folder_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn normalize_provider_key(raw: &str) -> String {
    let low = raw.trim().to_ascii_lowercase();
    let head = low.split(':').next().unwrap_or(&low);
    let head = head
        .rsplit_once("-w")
        .filter(|(_, n)| n.parse::<usize>().is_ok())
        .map_or(head, |(p, _)| p);
    if head == "agy" {
        "antigravity".to_string()
    } else {
        head.to_string()
    }
}

fn bead_xp_value(kind: &str, priority: u8, has_summary: bool) -> u64 {
    let base = match kind {
        "epic" | "convoy" | "molecule" => 250,
        "feature" => 150,
        "bug" => 125,
        "wisp" => 50,
        _ => 100,
    };
    let prio = match priority {
        0 => 100,
        1 => 50,
        2 => 20,
        _ => 0,
    };
    base + prio + if has_summary { 25 } else { 0 }
}

fn compute_home_telemetry(beads_view: Option<&BeadsRemoteView>) -> HomeTelemetry {
    let empty_arr = Vec::new();
    let beads = beads_view
        .and_then(|b| b.snapshot.get("beads"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_arr);
    let ready_arr = beads_view
        .and_then(|b| b.snapshot.get("ready"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_arr);
    let hooks = beads_view
        .and_then(|b| b.snapshot.get("hooks"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_arr);
    let mail = beads_view
        .and_then(|b| b.snapshot.get("mail"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_arr);
    let memories = beads_view
        .and_then(|b| b.snapshot.get("memories"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_arr);

    let cfg = beads_view
        .and_then(|b| b.policy.get("config"))
        .unwrap_or(&Value::Null);
    let stats = beads_view
        .and_then(|b| b.policy.get("stats"))
        .unwrap_or(&Value::Null);

    let orch_prov = str_field(cfg, "orchestratorProvider", "orchestrator_provider")
        .unwrap_or("muse")
        .to_string();
    let work_prov = str_field(cfg, "workhorseProvider", "workhorse_provider")
        .unwrap_or("antigravity")
        .to_string();
    let spec_prov = str_field(cfg, "specialistProvider", "specialist_provider")
        .unwrap_or("codex")
        .to_string();

    let mut shipped = 0usize;
    let mut in_progress = 0usize;
    let mut bead_xp = 0u64;
    let mut seat_closed = [0usize; 3];

    for b in beads {
        let status = b["status"].as_str().unwrap_or("open");
        let kind = b["kind"].as_str().unwrap_or("task");
        let priority = b["priority"].as_u64().unwrap_or(2) as u8;
        let has_summary = b["close_summary"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty());
        if status == "closed" {
            shipped += 1;
            bead_xp += bead_xp_value(kind, priority, has_summary);
            if let Some(assignee) = b["assignee"].as_str() {
                let norm = normalize_provider_key(assignee);
                if norm == normalize_provider_key(&orch_prov) {
                    seat_closed[0] += 1;
                } else if norm == normalize_provider_key(&spec_prov) {
                    seat_closed[2] += 1;
                } else {
                    seat_closed[1] += 1;
                }
            }
        } else if status == "in_progress" {
            in_progress += 1;
        }
    }

    let compliant_turns = u64_field(stats, "compliantTurns", "compliant_turns");
    let violations = u64_field(stats, "offBeadViolations", "off_bead_violations");
    let compliance_pct = if compliant_turns + violations == 0 {
        100
    } else {
        ((compliant_turns * 100) / (compliant_turns + violations)) as u32
    };

    let memory_xp = (memories.len() as u64) * 35;
    let compliance_xp = compliant_turns * 15;
    let total_xp = bead_xp + memory_xp + compliance_xp;
    let tier = RankTier::from_xp(total_xp);
    let (tier_ratio, xp_to_next, next_title) = if let Some(next) = tier.next() {
        let span = next.min_xp().saturating_sub(tier.min_xp()).max(1);
        let into = total_xp.saturating_sub(tier.min_xp());
        (
            (into as f32 / span as f32).clamp(0.0, 1.0),
            next.min_xp().saturating_sub(total_xp),
            Some(next.title()),
        )
    } else {
        (1.0, 0, None)
    };

    let unread_mail = mail
        .iter()
        .filter(|m| !m["acked"].as_bool().unwrap_or(false))
        .count();

    let convoy_val = beads_view.and_then(|b| b.convoy.as_ref());
    let convoy_status = convoy_val
        .and_then(|cv| cv["status"].as_str())
        .unwrap_or("stopped");
    let convoy_running = convoy_status == "running";
    let convoy_paused = convoy_status == "paused";
    let convoy_active = convoy_val
        .map(|cv| u64_field(cv, "activeCount", "active_count") as usize)
        .unwrap_or(0);
    let convoy_completed = convoy_val
        .map(|cv| u64_field(cv, "completedCount", "completed_count") as usize)
        .unwrap_or(0);
    let workers = convoy_val
        .and_then(|cv| cv["workers"].as_array())
        .unwrap_or(&empty_arr);

    let build_seat =
        |idx: usize, role: &'static str, callsign: &'static str, provider: String, accent: Hsla| {
            let prov_norm = normalize_provider_key(&provider);
            let live_worker = workers.iter().find(|w| {
                let st = w["status"].as_str().unwrap_or("");
                let w_role = w["role"].as_str().unwrap_or("");
                let w_prov = normalize_provider_key(w["provider"].as_str().unwrap_or(""));
                st == "running" && (w_role.eq_ignore_ascii_case(role) || w_prov == prov_norm)
            });
            let hook = hooks.iter().find(|h| {
                let h_role = h["role"].as_str().unwrap_or("");
                let h_agent = normalize_provider_key(h["agent"].as_str().unwrap_or(""));
                h_role.eq_ignore_ascii_case(role) || h_agent == prov_norm
            });

            if let Some(w) = live_worker {
                TriadSeatCard {
                    role,
                    callsign,
                    provider,
                    accent,
                    active_bead: str_field(w, "beadId", "bead_id").map(str::to_owned),
                    phase: str_field(w, "phase", "phase").map(str::to_owned),
                    active_tool: str_field(w, "activeTool", "active_tool").map(str::to_owned),
                    is_live: true,
                    closed_count: seat_closed[idx],
                }
            } else {
                TriadSeatCard {
                    role,
                    callsign,
                    provider,
                    accent,
                    active_bead: hook
                        .and_then(|h| str_field(h, "beadId", "bead_id"))
                        .map(str::to_owned),
                    phase: None,
                    active_tool: None,
                    is_live: false,
                    closed_count: seat_closed[idx],
                }
            }
        };

    let triad = [
        build_seat(0, "Orchestrator", "MAYOR", orch_prov, c::purple()),
        build_seat(1, "Workhorse", "POLECAT", work_prov, c::accent()),
        build_seat(2, "Specialist", "ARCHITECT", spec_prov, c::yellow()),
    ];

    let total = beads.len();
    let completion_pct = if total == 0 {
        0
    } else {
        ((shipped * 100) / total) as u32
    };

    HomeTelemetry {
        tier,
        total_xp,
        tier_ratio,
        xp_to_next,
        next_title,
        shipped,
        in_progress,
        ready: ready_arr.len(),
        total,
        completion_pct,
        compliance_pct,
        unread_mail,
        convoy_running,
        convoy_paused,
        convoy_active,
        convoy_completed,
        triad,
    }
}

fn convoy_phase_badge(phase: &str) -> (&'static str, Hsla) {
    match phase {
        "preparing" => ("PREPARING", c::text_muted()),
        "thinking" => ("THINKING", c::purple()),
        "streaming" => ("STREAMING", c::green()),
        "tool_running" => ("TOOL", c::accent()),
        "silent_warn" => ("SILENT", c::yellow()),
        "staging_handoff" => ("HANDING OFF", c::yellow()),
        "waiting_peer" => ("WAIT PEER", c::yellow()),
        "handed_off" => ("HANDED OFF", c::purple()),
        "escalated" => ("ESCALATED", c::purple()),
        "done" => ("DONE", c::green()),
        "failed" => ("FAILED", c::red()),
        "stopped" => ("STOPPED", c::text_muted()),
        _ => ("ACTIVE", c::accent()),
    }
}

fn gen_claim_id() -> String {
    let mut bytes = [0u8; 32];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_ok();
    if !filled {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        let mut s = (nanos as u64) ^ ((nanos >> 64) as u64) ^ 0x9e37_79b9_7f4a_7c15;
        for chunk in bytes.chunks_exact_mut(8) {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            chunk.copy_from_slice(&s.to_le_bytes());
        }
    }
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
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
        let (
            connected,
            client,
            url_input,
            device_name,
            computer_name,
            active_session_id,
            tailscale_url,
            usb_url,
        ) = if let Some(conn) = saved {
            if !conn.theme_id.trim().is_empty() {
                c::set(AppTheme::from_id(&conn.theme_id));
            }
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
                conn.tailscale_url,
                conn.usb_url,
            )
        } else {
            (
                false,
                None,
                DEFAULT_TAILSCALE_HINT.to_string(),
                default_device.clone(),
                String::new(),
                None,
                None,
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
            tab: MobileTab::Home,
            beads_sub: BeadsSubTab::Queue,
            beads_filter: BeadsFilter::Ready,
            code_sub: CodeSubTab::Git,
            more_sub: MoreSubTab::Settings,
            connected,
            full_control: true,
            computer_name,
            device_name: device_name.clone(),
            client,
            tailscale_url,
            usb_url,
            usb_detected: None,
            fallback_usb_url: None,
            url_input,
            invite_input: String::new(),
            name_input: device_name,
            pairing_claim_id: None,
            pair_status: String::new(),
            active_field: None,
            ime_queue,
            composer_input: String::new(),
            new_bead_input: String::new(),
            convoy_dispatch_input: String::new(),
            convoy_dispatch_target: "@all",
            git_commit_input: String::new(),
            terminal_cmd_input: String::new(),
            session_sheet_open: false,
            new_session_provider: "codex",
            model_sheet_open: false,
            available_models: Vec::new(),
            models_provider: String::new(),
            selected_model: None,
            handoff_draft: None,
            sessions: Vec::new(),
            projects: Vec::new(),
            active_session_id,
            replay: ReplayData::default(),
            expanded_tools: HashSet::new(),
            expanded_notepads: HashSet::new(),
            beads: None,
            git_state: None,
            selected_diff: None,
            terminal: TerminalView::default(),
            diagnostics: Vec::new(),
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
        } else {
            app.probe_usb_desktop();
        }
        app
    }

    fn persist_connection(&self) {
        if let Some(cli) = &self.client {
            storage::save_connection(&SavedConnection {
                base_url: cli.base_url.clone(),
                token: cli.token.clone(),
                device_name: self.device_name.clone(),
                computer_name: self.computer_name.clone(),
                last_session_id: self.active_session_id.clone(),
                theme_id: c::current().id().to_string(),
                tailscale_url: self.tailscale_url.clone(),
                usb_url: self.usb_url.clone(),
            });
        }
    }

    fn probe_usb_desktop(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::UsbDetected(Client::probe_usb_bootstrap()));
        });
    }

    fn start_usb_auto_connect(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        self.blur_keyboard(cx);
        self.pair_status = "Detected USB cable — configuring Tailscale & pairing…".into();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::UsbPairBootstrapped(Client::request_usb_pair()));
        });
        cx.notify();
    }

    fn try_switch_transport(&mut self, target_url: String) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        let norm = storage::normalize_base_url(&target_url);
        if norm.is_empty() || norm == cli.base_url {
            return;
        }
        let next_cli = Client::new(norm.clone(), cli.token);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            if let Ok(info) = next_cli.me_info() {
                let _ = tx.send(BgMsg::TransportSwitched {
                    new_url: norm,
                    info,
                });
            }
        });
    }

    fn active_session(&self) -> Option<&SessionSummary> {
        let sid = self.active_session_id.as_ref()?;
        self.sessions.iter().find(|s| &s.id == sid)
    }

    fn active_workspace(&self) -> Option<String> {
        self.active_session()
            .map(|s| s.workspace.clone())
            .filter(|w| !w.trim().is_empty())
            .or_else(|| self.beads.as_ref().map(|b| b.workspace.clone()))
            .or_else(|| self.projects.first().map(|p| p.path.clone()))
    }

    fn active_provider(&self) -> String {
        self.active_session()
            .map(|s| s.provider.clone())
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| "codex".to_string())
    }

    fn on_tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;

        // 1. Drain native QR scanner / Android deep links
        let deep_links = bridge::drain_deep_links();
        for link in deep_links {
            dirty = true;
            self.handle_deep_link(&link, cx);
        }

        // 2. Drain Android IME text input events
        let texts: Vec<String> = self
            .ime_queue
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for chunk in texts {
            dirty = true;
            self.apply_ime_text(&chunk);
        }

        // 3. Drain background HTTP results
        while let Ok(msg) = self.rx.try_recv() {
            dirty = true;
            self.handle_bg(msg);
        }

        // 4. Periodic polling (pairing finish check or live view telemetry)
        self.tick_counter = self.tick_counter.wrapping_add(1);
        if let Some(claim_id) = self.pairing_claim_id.clone() {
            if self.tick_counter % 8 == 0 {
                self.poll_pair_finish(claim_id);
            }
        } else if self.connected {
            let convoy_live = self
                .beads
                .as_ref()
                .and_then(|b| b.convoy.as_ref())
                .and_then(|cv| cv["status"].as_str())
                == Some("running");
            let poll_every = if self.replay.running || convoy_live || self.terminal.running {
                7
            } else {
                24
            };
            if self.tick_counter % poll_every == 0 {
                match self.tab {
                    MobileTab::Home => {
                        self.fetch_beads();
                        self.fetch_sessions();
                    }
                    MobileTab::Chat => {
                        if let Some(sid) = self.active_session_id.clone() {
                            self.fetch_replay(sid);
                        } else {
                            self.fetch_sessions();
                        }
                        if self.tick_counter % 48 == 0 {
                            self.fetch_beads();
                        }
                    }
                    MobileTab::Beads => {
                        self.fetch_beads();
                    }
                    MobileTab::Code => match self.code_sub {
                        CodeSubTab::Git => self.fetch_git_state(),
                        CodeSubTab::Terminal => self.fetch_terminal(),
                        CodeSubTab::Problems => self.fetch_diagnostics(),
                    },
                    MobileTab::More => match self.more_sub {
                        MoreSubTab::Routines => self.fetch_routines(),
                        MoreSubTab::Market => self.fetch_self_improve(),
                        MoreSubTab::Settings => {}
                    },
                }
            }
        } else if self.tick_counter % 25 == 0 {
            self.probe_usb_desktop();
        }

        if dirty {
            cx.notify();
        }
    }

    fn handle_deep_link(&mut self, raw: &str, cx: &mut Context<Self>) {
        let parsed = storage::parse_invite_full(raw);
        if parsed.url.is_none() && parsed.code.is_none() {
            return;
        }
        bridge::haptic_tap();

        // Remember Tailscale + USB endpoints from dual handoff links.
        if let Some(u) = &parsed.url {
            if u.contains(".ts.net") {
                self.tailscale_url = Some(u.clone());
            } else if u == DEFAULT_USB_URL {
                self.usb_url = Some(u.clone());
            }
        }
        if let Some(usb_fb) = &parsed.usb_fallback {
            self.usb_url = Some(usb_fb.clone());
        }

        // If already connected to this desktop, keep the existing session alive and
        // seamlessly upgrade USB -> Tailscale if Tailscale just became available!
        if self.connected {
            if let Some(cli) = &self.client {
                let same_target = parsed.url.as_deref() == Some(cli.base_url.as_str())
                    || parsed.usb_fallback.as_deref() == Some(cli.base_url.as_str());
                if same_target {
                    self.persist_connection();
                    if cli.base_url == DEFAULT_USB_URL {
                        if let Some(ts) = self.tailscale_url.clone() {
                            self.try_switch_transport(ts);
                        }
                    }
                    self.toast = Some(("USB link synced with desktop.".into(), false));
                    return;
                }
            }
            storage::clear_connection();
            self.connected = false;
            self.client = None;
        }

        self.fallback_usb_url = parsed.usb_fallback;
        if let Some(u) = parsed.url {
            self.url_input = u;
        }
        if let Some(c_code) = parsed.code {
            self.invite_input = c_code;
        }
        if !self.url_input.trim().is_empty() && !self.invite_input.trim().is_empty() {
            self.pair_status = if self.url_input.contains(".ts.net") {
                "USB handoff received — connecting via Tailscale…".into()
            } else {
                "Connecting to desktop…".into()
            };
            self.start_pairing(cx);
        } else {
            self.pair_status = "Link loaded — check fields and tap Pair with Desktop.".into();
        }
    }

    fn apply_ime_text(&mut self, chunk: &str) {
        let Some(field) = self.active_field else {
            return;
        };
        let target: &mut String = match field {
            ActiveField::Url => &mut self.url_input,
            ActiveField::Invite => &mut self.invite_input,
            ActiveField::DeviceName => &mut self.name_input,
            ActiveField::Composer => &mut self.composer_input,
            ActiveField::NewBeadTitle => &mut self.new_bead_input,
            ActiveField::HandoffNote => {
                if let Some(draft) = self.handoff_draft.as_mut() {
                    &mut draft.note
                } else {
                    return;
                }
            }
            ActiveField::ConvoyDispatch => &mut self.convoy_dispatch_input,
            ActiveField::GitCommitMsg => &mut self.git_commit_input,
            ActiveField::TerminalCmd => &mut self.terminal_cmd_input,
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
            BgMsg::Connected(me) => {
                self.connected = true;
                self.computer_name = me.computer;
                self.device_name = me.device;
                self.full_control = me.control;
                if let Some(ts) = me.tailscale_url {
                    self.tailscale_url = Some(ts);
                }
                if let Some(usb_u) = me.usb_url {
                    self.usb_url = Some(usb_u);
                }
                self.busy_label = None;
                self.persist_connection();
                self.refresh_all();
            }
            BgMsg::AuthFailed(err) => {
                self.busy_label = None;
                // Seamless unplug failover: if USB cable dropped and Tailscale is known, switch!
                let on_usb = self
                    .client
                    .as_ref()
                    .is_some_and(|c| c.base_url == DEFAULT_USB_URL);
                if on_usb && err.starts_with("Network error:") {
                    if let Some(ts) = self.tailscale_url.clone() {
                        self.try_switch_transport(ts);
                        return;
                    }
                }
                self.toast = Some((err, true));
            }
            BgMsg::UsbDetected(info) => {
                if let Some(ref det) = info {
                    if let Some(ts) = &det.tailscale_url {
                        self.tailscale_url = Some(ts.clone());
                    }
                    self.usb_url = Some(det.usb_url.clone());
                    if self.url_input == DEFAULT_TAILSCALE_HINT || self.url_input.trim().is_empty()
                    {
                        self.url_input = det
                            .tailscale_url
                            .clone()
                            .unwrap_or_else(|| det.usb_url.clone());
                    }
                }
                self.usb_detected = info;
            }
            BgMsg::UsbPairBootstrapped(res) => match res {
                Ok(boot) => {
                    self.usb_url = Some(boot.usb_url.clone());
                    if let Some(ts) = boot.tailscale_url.clone() {
                        self.tailscale_url = Some(ts.clone());
                        self.url_input = ts;
                        self.fallback_usb_url = Some(boot.usb_url);
                    } else {
                        self.url_input = boot.usb_url;
                        self.fallback_usb_url = None;
                    }
                    self.invite_input = boot.invitation;
                    self.pair_status = if self.url_input.contains(".ts.net") {
                        format!("Connecting to {} via Tailscale…", boot.computer)
                    } else {
                        format!("Connecting to {} via USB…", boot.computer)
                    };
                    let url = storage::normalize_base_url(&self.url_input);
                    let fallback = self.fallback_usb_url.clone();
                    let invite = self.invite_input.trim().to_string();
                    let name = if self.name_input.trim().is_empty() {
                        bridge::device_model_name()
                    } else {
                        self.name_input.trim().to_string()
                    };
                    let claim_id = gen_claim_id();
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let primary = Client::new(url.clone(), String::new());
                        match primary.pair_claim(&invite, &claim_id, &name) {
                            Ok(_) => {
                                let _ = tx.send(BgMsg::PairClaimed {
                                    claim_id,
                                    active_url: url,
                                    used_fallback: false,
                                });
                            }
                            Err(primary_err) => {
                                if let Some(fb) = fallback.filter(|f| f != &url) {
                                    let usb_cli = Client::new(fb.clone(), String::new());
                                    if usb_cli.pair_claim(&invite, &claim_id, &name).is_ok() {
                                        let _ = tx.send(BgMsg::PairClaimed {
                                            claim_id,
                                            active_url: fb,
                                            used_fallback: true,
                                        });
                                        return;
                                    }
                                }
                                let _ = tx.send(BgMsg::PairError(primary_err));
                            }
                        }
                    });
                }
                Err(err) => {
                    self.pair_status = err.clone();
                    self.toast = Some((err, true));
                }
            },
            BgMsg::TransportSwitched { new_url, info } => {
                if let Some(cli) = self.client.as_mut() {
                    cli.base_url = new_url.clone();
                }
                self.url_input = new_url.clone();
                self.computer_name = info.computer;
                self.device_name = info.device;
                self.full_control = info.control;
                if let Some(ts) = info.tailscale_url {
                    self.tailscale_url = Some(ts);
                }
                if let Some(u) = info.usb_url {
                    self.usb_url = Some(u);
                }
                self.persist_connection();
                self.toast = Some((
                    if new_url.contains(".ts.net") {
                        "Switched to Tailscale HTTPS!".into()
                    } else {
                        "Switched to direct USB tunnel!".into()
                    },
                    false,
                ));
                self.refresh_all();
            }
            BgMsg::PairClaimed {
                claim_id,
                active_url,
                used_fallback,
            } => {
                self.url_input = active_url;
                self.pairing_claim_id = Some(claim_id.clone());
                self.pair_status = if used_fallback {
                    "Tailscale unreachable on phone — paired via USB! Approve on desktop…".into()
                } else if self.url_input.contains(".ts.net") {
                    "Tailscale link ready! Approve this phone in VelumCode 2.0 on your desktop…"
                        .into()
                } else {
                    "Request sent! Approve this phone in VelumCode 2.0 on your desktop…".into()
                };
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
                    theme_id: c::current().id().to_string(),
                    tailscale_url: self.tailscale_url.clone(),
                    usb_url: self.usb_url.clone(),
                });
                self.toast = Some(("Paired with VelumCode 2.0 desktop!".into(), false));
                self.tab = MobileTab::Home;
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
                            if changed {
                                self.persist_connection();
                                self.selected_diff = None;
                                self.fetch_beads();
                                self.fetch_git_state();
                                self.fetch_diagnostics();
                            }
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
                        self.session_sheet_open = false;
                        self.replay = ReplayData::default();
                        self.tab = MobileTab::Chat;
                        self.persist_connection();
                        self.toast = Some(("New desktop conversation ready.".into(), false));
                        self.fetch_sessions();
                        self.fetch_replay(sid);
                        self.fetch_beads();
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
            BgMsg::ModelsLoaded { provider, result } => match result {
                Ok(models) => {
                    self.models_provider = provider;
                    self.available_models = models;
                }
                Err(e) => self.toast = Some((e, true)),
            },
            BgMsg::BeadsLoaded(Ok(view)) => {
                self.beads = Some(view);
            }
            BgMsg::BeadsLoaded(Err(_)) => {}
            BgMsg::GitStateLoaded(Ok(gs)) => {
                self.git_state = Some(gs);
            }
            BgMsg::GitStateLoaded(Err(_)) => {}
            BgMsg::GitDiffLoaded {
                path,
                staged,
                result,
            } => match result {
                Ok(diff) => {
                    self.selected_diff = Some((path, staged, diff));
                }
                Err(e) => self.toast = Some((e, true)),
            },
            BgMsg::TerminalLoaded(Ok(tv)) => {
                self.terminal = tv;
            }
            BgMsg::TerminalLoaded(Err(e)) => self.toast = Some((e, true)),
            BgMsg::DiagnosticsLoaded(Ok(items)) => {
                self.diagnostics = items;
            }
            BgMsg::DiagnosticsLoaded(Err(_)) => {}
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
                        match self.tab {
                            MobileTab::Home | MobileTab::Beads => self.fetch_beads(),
                            MobileTab::Code => match self.code_sub {
                                CodeSubTab::Git => self.fetch_git_state(),
                                CodeSubTab::Terminal => self.fetch_terminal(),
                                CodeSubTab::Problems => self.fetch_diagnostics(),
                            },
                            MobileTab::More => match self.more_sub {
                                MoreSubTab::Routines => self.fetch_routines(),
                                MoreSubTab::Market => {
                                    self.fetch_market();
                                    self.fetch_self_improve();
                                }
                                MoreSubTab::Settings => {}
                            },
                            MobileTab::Chat => {}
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

    // ─────────────────────────────────────────────────────────────────────────
    // Background API Actions
    // ─────────────────────────────────────────────────────────────────────────

    fn verify_and_refresh(&mut self) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        self.busy_label = Some("Syncing with VelumCode desktop…".into());
        let tx = self.tx.clone();
        std::thread::spawn(move || match cli.me_info() {
            Ok(info) => {
                let _ = tx.send(BgMsg::Connected(info));
            }
            Err(e) => {
                let _ = tx.send(BgMsg::AuthFailed(e));
            }
        });
    }

    fn refresh_all(&self) {
        self.fetch_sessions();
        self.fetch_projects();
        self.fetch_beads();
        self.fetch_git_state();
        self.fetch_diagnostics();
        self.fetch_routines();
        self.fetch_market();
        self.fetch_self_improve();
        if let Some(sid) = self.active_session_id.clone() {
            self.fetch_replay(sid);
        }
    }

    fn start_qr_scan(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        self.blur_keyboard(cx);
        match bridge::trigger_qr_scan() {
            Ok(()) => {
                self.pair_status = "Opening camera to scan VelumCode QR…".into();
                self.toast = Some((
                    "Point camera at Desktop Settings → Remote Access QR.".into(),
                    false,
                ));
            }
            Err(err) => {
                self.pair_status = err.clone();
                self.toast = Some((err, true));
            }
        }
        cx.notify();
    }

    fn start_pairing(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        self.blur_keyboard(cx);
        let url = storage::normalize_base_url(&self.url_input);
        let invite = self.invite_input.trim().to_string();
        if url.is_empty() || invite.is_empty() {
            self.pair_status =
                "Scan the Desktop QR code, paste an invite link, or enter URL + code.".into();
            cx.notify();
            return;
        }
        let name = if self.name_input.trim().is_empty() {
            bridge::device_model_name()
        } else {
            self.name_input.trim().to_string()
        };
        let claim_id = gen_claim_id();
        self.pair_status = "Sending pairing request to desktop…".into();
        let fallback = self.fallback_usb_url.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let cli = Client::new(url.clone(), String::new());
            match cli.pair_claim(&invite, &claim_id, &name) {
                Ok(_) => {
                    let _ = tx.send(BgMsg::PairClaimed {
                        claim_id,
                        active_url: url,
                        used_fallback: false,
                    });
                }
                Err(e) => {
                    if let Some(fb) = fallback.filter(|f| f != &url) {
                        let usb_cli = Client::new(fb.clone(), String::new());
                        if usb_cli.pair_claim(&invite, &claim_id, &name).is_ok() {
                            let _ = tx.send(BgMsg::PairClaimed {
                                claim_id,
                                active_url: fb,
                                used_fallback: true,
                            });
                            return;
                        }
                    }
                    let _ = tx.send(BgMsg::PairError(e));
                }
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
        let Some(cli) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::SessionsLoaded(cli.sessions()));
        });
    }

    fn fetch_projects(&self) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ProjectsLoaded(cli.projects()));
        });
    }

    fn fetch_replay(&self, session_id: String) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.replay(&session_id);
            let _ = tx.send(BgMsg::ReplayLoaded {
                session_id,
                result: res,
            });
        });
    }

    fn fetch_models(&self, provider: String) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.provider_models(&provider);
            let _ = tx.send(BgMsg::ModelsLoaded {
                provider,
                result: res,
            });
        });
    }

    fn fetch_beads(&self) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        let ws = self.active_workspace();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::BeadsLoaded(cli.beads(ws.as_deref())));
        });
    }

    fn fetch_git_state(&self) {
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::GitStateLoaded(cli.git_state(&sid)));
        });
    }

    fn fetch_git_diff(&self, path: String, staged: bool) {
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.git_diff(&sid, &path, staged);
            let _ = tx.send(BgMsg::GitDiffLoaded {
                path,
                staged,
                result: res,
            });
        });
    }

    fn run_git_action(
        &mut self,
        action: &'static str,
        path: Option<String>,
        message: Option<String>,
        cx: &mut Context<Self>,
    ) {
        bridge::haptic_tap();
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            self.toast = Some(("Select an active session first.".into(), true));
            cx.notify();
            return;
        };
        self.busy_label = Some(format!("Git {action}…"));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.git_action(&sid, action, path.as_deref(), message.as_deref());
            let _ = tx.send(BgMsg::ActionResult(res));
        });
        cx.notify();
    }

    fn fetch_terminal(&self) {
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::TerminalLoaded(cli.terminal_poll(&sid)));
        });
    }

    fn run_terminal_cmd(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let cmd = self.terminal_cmd_input.trim().to_string();
        if cmd.is_empty() {
            return;
        }
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            self.toast = Some(("Select an active session first.".into(), true));
            cx.notify();
            return;
        };
        self.terminal_cmd_input.clear();
        self.blur_keyboard(cx);
        self.terminal.running = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::TerminalLoaded(cli.terminal_run(&sid, &cmd)));
        });
        cx.notify();
    }

    fn fetch_diagnostics(&self) {
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::DiagnosticsLoaded(cli.diagnostics(&sid)));
        });
    }

    fn fetch_routines(&self) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::RoutinesLoaded(cli.routines()));
        });
    }

    fn fetch_market(&self) {
        let Some(cli) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::MarketLoaded(cli.market()));
        });
    }

    fn fetch_self_improve(&self) {
        let Some(cli) = self.client.clone() else {
            return;
        };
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
                cli.steer(&sid, &text)
                    .map(|_| "Steering note injected.".into())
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

    fn create_session_in(
        &mut self,
        workspace: String,
        provider: &'static str,
        cx: &mut Context<Self>,
    ) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else {
            return;
        };
        self.busy_label = Some(format!("Starting {provider} session…"));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.new_session(&workspace, provider);
            let _ = tx.send(BgMsg::SessionCreated(res));
        });
        cx.notify();
    }

    fn select_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let (Some(cli), Some(sid)) = (self.client.clone(), self.active_session_id.clone()) else {
            return;
        };
        self.selected_model = Some(model_id.clone());
        self.model_sheet_open = false;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.configure_session(&sid, Some(&model_id), None);
            let _ = tx.send(BgMsg::ActionResult(res));
        });
        cx.notify();
    }

    fn dispatch_beads_action(&mut self, body: Value, ok_msg: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else {
            return;
        };
        self.busy_label = Some("Updating Beads…".into());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.beads_action(body).map(|_| ok_msg);
            let _ = tx.send(BgMsg::ActionResult(res));
        });
        cx.notify();
    }

    fn dispatch_convoy_action(&mut self, body: Value, ok_msg: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else {
            return;
        };
        self.busy_label = Some("Updating Convoy…".into());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = cli.beads_convoy(body).map(|_| ok_msg);
            let _ = tx.send(BgMsg::ActionResult(res));
        });
        cx.notify();
    }

    fn work_bead_in_chat(&mut self, bead_id: String, title: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        if let Some(ws) = self.active_workspace() {
            let agent = self.active_provider();
            self.dispatch_beads_action(
                json!({
                    "workspace": ws,
                    "action": "claim",
                    "id": bead_id,
                    "assignee": agent,
                }),
                format!("Claimed {bead_id} — ready in Chat."),
                cx,
            );
        }
        self.composer_input = format!("Work on bead {bead_id}: {title}");
        self.tab = MobileTab::Chat;
        cx.notify();
    }

    fn submit_handoff(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.handoff_draft.take() else {
            return;
        };
        let Some(ws) = self.active_workspace() else {
            self.toast = Some(("No active workspace for Beads handoff.".into(), true));
            cx.notify();
            return;
        };
        self.blur_keyboard(cx);
        let from_agent = self.active_provider();
        let to_agent = draft.to_agent.clone();
        let body = json!({
            "workspace": ws,
            "action": "handoff",
            "id": draft.bead_id,
            "from_agent": from_agent,
            "to_agent": draft.to_agent,
            "to_role": draft.to_role,
            "note": draft.note,
            "pin_target": true,
        });
        self.dispatch_beads_action(
            body,
            format!("Handed off {} → {to_agent}.", draft.bead_id),
            cx,
        );
    }

    fn create_quick_bead(&mut self, cx: &mut Context<Self>) {
        let title = self.new_bead_input.trim().to_string();
        if title.is_empty() {
            return;
        }
        let Some(ws) = self.active_workspace() else {
            self.toast = Some(("No active workspace for Beads.".into(), true));
            cx.notify();
            return;
        };
        self.new_bead_input.clear();
        self.blur_keyboard(cx);
        self.dispatch_beads_action(
            json!({
                "workspace": ws,
                "action": "create",
                "title": title,
                "kind": "task",
                "priority": 2,
            }),
            "Bead added to queue.".into(),
            cx,
        );
    }

    fn send_convoy_dispatch(&mut self, cx: &mut Context<Self>) {
        let msg = self.convoy_dispatch_input.trim().to_string();
        if msg.is_empty() {
            return;
        }
        let Some(ws) = self.active_workspace() else {
            self.toast = Some(("No active workspace for Convoy.".into(), true));
            cx.notify();
            return;
        };
        let payload_msg = if msg.starts_with('@') {
            msg
        } else {
            format!("{} {msg}", self.convoy_dispatch_target)
        };
        self.convoy_dispatch_input.clear();
        self.blur_keyboard(cx);
        self.dispatch_convoy_action(
            json!({
                "workspace": ws,
                "action": "enqueue",
                "message": payload_msg,
            }),
            "Dispatched to Convoy workers.".into(),
            cx,
        );
    }

    fn run_routine(&mut self, id: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ActionResult(cli.run_routine(&id)));
        });
        cx.notify();
    }

    fn stop_routine(&mut self, id: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ActionResult(cli.stop_routine(&id)));
        });
        cx.notify();
    }

    fn install_market_item(&mut self, item_id: String, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else {
            return;
        };
        let ws = self.active_workspace().unwrap_or_default();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ActionResult(cli.market_install(&item_id, &ws)));
        });
        cx.notify();
    }

    fn trigger_reflect(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        let Some(cli) = self.client.clone() else {
            return;
        };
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
        let sid = self
            .active_session_id
            .clone()
            .unwrap_or_else(|| "mobile".into());
        let ws = self.active_workspace().unwrap_or_default();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMsg::ActionResult(
                cli.self_improve_reflect(&sid, &ws, &excerpt),
            ));
        });
        cx.notify();
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        bridge::haptic_tap();
        storage::clear_connection();
        self.connected = false;
        self.client = None;
        self.sessions.clear();
        self.beads = None;
        self.git_state = None;
        self.selected_diff = None;
        self.diagnostics.clear();
        self.replay = ReplayData::default();
        self.active_session_id = None;
        self.session_sheet_open = false;
        self.model_sheet_open = false;
        self.handoff_draft = None;
        self.toast = Some(("Disconnected from desktop.".into(), false));
        cx.notify();
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Shared Input Widget Helper
    // ─────────────────────────────────────────────────────────────────────────

    fn render_input_box(
        &self,
        id: &'static str,
        value: &str,
        placeholder: &'static str,
        target: ActiveField,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let focused = self.active_field == Some(target);
        let shown = if value.is_empty() {
            placeholder.to_string()
        } else {
            value.to_string()
        };
        div()
            .id(id)
            .w_full()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(c::editor_dark())
            .border_1()
            .border_color(if focused {
                c::accent()
            } else {
                c::border_strong()
            })
            .flex()
            .items_center()
            .gap(px(2.))
            .text_size(px(13.))
            .text_color(if value.is_empty() {
                c::text_subtle()
            } else {
                c::text()
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.focus_field(target, cx);
            }))
            .child(div().min_w_0().child(shown))
            .when(focused, |row| row.child(ui::caret_bar()))
    }

    // ─────────────────────────────────────────────────────────────────────────
    // 1. Pairing / Connect Screen (Disconnected)
    // ─────────────────────────────────────────────────────────────────────────

    fn render_pair_screen(&self, cx: &Context<Self>) -> AnyElement {
        let pairing_live = self.pairing_claim_id.is_some();

        let preset_pill =
            |id: &'static str, label: &'static str, url: &'static str, accent: Hsla| {
                let selected = self.url_input.trim() == url;
                div()
                    .id(id)
                    .flex_1()
                    .py(px(8.))
                    .px(px(6.))
                    .rounded(px(9.))
                    .bg(if selected {
                        accent.opacity(0.18)
                    } else {
                        c::editor_dark()
                    })
                    .border_1()
                    .border_color(if selected { accent } else { c::border_strong() })
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(MONO)
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if selected { accent } else { c::text_muted() })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        bridge::haptic_tap();
                        this.url_input = url.to_string();
                        cx.notify();
                    }))
                    .child(label)
            };

        div()
            .id("pair-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(14.))
            .py(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    // Instant USB Cable Auto-Detect Card (shown whenever plugged into Desktop)
                    .when_some(self.usb_detected.clone(), |col, det| {
                        let has_ts = det.tailscale_url.is_some();
                        let btn_label = if has_ts {
                            "Auto-Connect via Tailscale"
                        } else {
                            "Auto-Connect via USB"
                        };
                        let subtitle = if let Some(ts) = &det.tailscale_url {
                            format!("Tailscale ready ({ts}) — connects wirelessly & stays paired after unplugging.")
                        } else if det.tailscale_connected {
                            "Desktop Tailscale is signed in — tap below to auto-start Tailscale Serve & pair.".to_string()
                        } else {
                            "Connected over USB cable — tap below to pair immediately (no QR needed).".to_string()
                        };
                        col.child(
                            ui::hud_card(c::green(), true).child(
                                div()
                                    .p(px(14.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(9.))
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
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .font_family(MONO)
                                                            .text_size(px(10.))
                                                            .text_color(c::green())
                                                            .child("USB CABLE DETECTED"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(15.))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(c::text())
                                                            .truncate()
                                                            .child(det.computer),
                                                    ),
                                            )
                                            .child(ui::hud_badge(
                                                "usb-det-b",
                                                if has_ts { "TAILSCALE" } else { "USB READY" },
                                                c::green(),
                                                true,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(c::text_muted())
                                            .child(subtitle),
                                    )
                                    .child(
                                        ui::pill_button(
                                            "btn-usb-autoconnect",
                                            btn_label,
                                            c::green(),
                                            true,
                                        )
                                        .w_full()
                                        .py(px(11.))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.start_usb_auto_connect(cx);
                                        })),
                                    ),
                            ),
                        )
                    })
                    // Hero Stage Card
                    .child(motion::spring_stagger(
                        "pair-hero",
                        0,
                        40,
                        10.0,
                        ui::hud_card(c::accent(), true).child(
                            div()
                                .p(px(16.))
                                .flex()
                                .flex_col()
                                .gap(px(10.))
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
                                                .gap(px(8.))
                                                .child(
                                                    div()
                                                        .size(px(26.))
                                                        .rounded(px(7.))
                                                        .bg(c::accent())
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .font_family(MONO)
                                                        .text_size(px(13.))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(c::contrast_fg(c::accent()))
                                                        .child("V"),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(19.))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(c::text())
                                                        .child("VelumCode 2.0"),
                                                ),
                                        )
                                        .child(ui::hud_badge(
                                            "pair-badge",
                                            "MOBILE",
                                            c::accent(),
                                            pairing_live,
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(c::text_muted())
                                        .child("Desktop-mirror command deck. Connect over Tailscale HTTPS, LAN Wi-Fi, or Android USB to steer agents, run Beads Convoys, and inspect Git diffs."),
                                )
                                .child(
                                    div()
                                        .p(px(10.))
                                        .rounded(px(8.))
                                        .bg(c::editor_dark())
                                        .border_1()
                                        .border_color(c::border())
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .font_family(MONO)
                                        .text_size(px(11.))
                                        .text_color(c::text_muted())
                                        .child("1. Open VelumCode 2.0 → Settings → Remote Access")
                                        .child("2. Click Connect via Tailscale & Generate QR")
                                        .child("3. Tap Scan Tailscale QR below & approve on PC"),
                                )
                                // Primary QR + Paste Invite actions
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(8.))
                                        .child(
                                            ui::pill_button(
                                                "btn-scan-qr",
                                                "Scan Tailscale QR",
                                                c::accent(),
                                                true,
                                            )
                                            .flex_1()
                                            .py(px(12.))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.start_qr_scan(cx);
                                            })),
                                        )
                                        .child(
                                            ui::pill_button(
                                                "btn-paste-invite",
                                                "Paste Invite",
                                                c::blue(),
                                                false,
                                            )
                                            .py(px(12.))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                bridge::haptic_tap();
                                                if let Some(clip) = bridge::read_clipboard_text() {
                                                    let (url, code) =
                                                        storage::parse_invite_paste(&clip);
                                                    if let Some(u) = url {
                                                        this.url_input = u;
                                                    }
                                                    if let Some(code) = code {
                                                        this.invite_input = code;
                                                    }
                                                    this.pair_status =
                                                        "Invite pasted from clipboard.".into();
                                                } else {
                                                    this.pair_status =
                                                        "Clipboard is empty.".into();
                                                }
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        ),
                    ))
                    // Quick transport presets
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(ui::section_header("TRANSPORT PRESETS", None))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .child(preset_pill(
                                        "preset-ts",
                                        "Tailscale :8443",
                                        DEFAULT_TAILSCALE_HINT,
                                        c::accent(),
                                    ))
                                    .child(preset_pill(
                                        "preset-lan",
                                        "LAN :43828",
                                        DEFAULT_LAN_HINT,
                                        c::blue(),
                                    ))
                                    .child(preset_pill(
                                        "preset-usb",
                                        "USB :43827",
                                        DEFAULT_USB_URL,
                                        c::green(),
                                    )),
                            ),
                    )
                    // Manual fields card
                    .child(
                        ui::hud_card(c::border_strong(), false).child(
                            div()
                                .p(px(14.))
                                .flex()
                                .flex_col()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .font_family(MONO)
                                                .text_color(c::text_subtle())
                                                .child("DESKTOP SERVER URL"),
                                        )
                                        .child(self.render_input_box(
                                            "fld-url",
                                            &self.url_input,
                                            DEFAULT_TAILSCALE_HINT,
                                            ActiveField::Url,
                                            cx,
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .font_family(MONO)
                                                .text_color(c::text_subtle())
                                                .child("PAIRING INVITATION CODE"),
                                        )
                                        .child(self.render_input_box(
                                            "fld-invite",
                                            &self.invite_input,
                                            "Paste or scan invitation code",
                                            ActiveField::Invite,
                                            cx,
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .font_family(MONO)
                                                .text_color(c::text_subtle())
                                                .child("THIS DEVICE NAME"),
                                        )
                                        .child(self.render_input_box(
                                            "fld-name",
                                            &self.name_input,
                                            "My Android Phone",
                                            ActiveField::DeviceName,
                                            cx,
                                        )),
                                )
                                .child(
                                    ui::pill_button(
                                        "btn-pair-go",
                                        if pairing_live {
                                            "Waiting for Desktop Approval…"
                                        } else {
                                            "Pair with Desktop"
                                        },
                                        c::accent(),
                                        true,
                                    )
                                    .w_full()
                                    .py(px(12.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_pairing(cx);
                                    })),
                                ),
                        ),
                    )
                    // Live pairing banner
                    .when(!self.pair_status.is_empty() || pairing_live, |col| {
                        col.child(
                            ui::hud_card(c::accent(), pairing_live)
                                .child(motion::busy_line("pair-busy", pairing_live, c::accent()))
                                .child(
                                    div()
                                        .p(px(12.))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(if pairing_live {
                                            motion::pulse_dot("pair-wait-dot", c::accent())
                                        } else {
                                            motion::dot(c::accent())
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_size(px(12.))
                                                .text_color(c::text())
                                                .child(self.pair_status.clone()),
                                        ),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    // ─────────────────────────────────────────────────────────────────────────
    // 2. Home Tab (Desktop Dashboard Mirror)
    // ─────────────────────────────────────────────────────────────────────────

    fn render_home_tab(&self, cx: &Context<Self>) -> AnyElement {
        let tel = compute_home_telemetry(self.beads.as_ref());
        let diag_errors = self
            .diagnostics
            .iter()
            .filter(|d| d.severity.eq_ignore_ascii_case("error"))
            .count();
        let git_dirty = self
            .git_state
            .as_ref()
            .map(|g| g.staged.len() + g.unstaged.len() + g.untracked.len())
            .unwrap_or(0);

        let empty_beads = Vec::new();
        let active_quests: Vec<&Value> = self
            .beads
            .as_ref()
            .and_then(|b| b.snapshot.get("beads"))
            .and_then(Value::as_array)
            .unwrap_or(&empty_beads)
            .iter()
            .filter(|b| matches!(b["status"].as_str(), Some("in_progress") | Some("open")))
            .take(5)
            .collect();

        let xp_note = match tel.next_title {
            Some(next) => format!("{} XP to {next}", tel.xp_to_next),
            None => "MAX RANK".to_string(),
        };

        div()
            .id("m-home-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(12.))
            // 1. Gamified Beads Rank & XP Hero Card
            .child(motion::spring_stagger(
                "home-hero",
                0,
                40,
                8.0,
                ui::hud_card(tel.tier.accent(), true).child(
                    div()
                        .p(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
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
                                                .font_family(MONO)
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(tel.tier.accent())
                                                .child(format!(
                                                    "BEADS COMMAND · {}",
                                                    tel.tier.roman()
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(20.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(c::text())
                                                .child(tel.tier.title()),
                                        ),
                                )
                                .child(
                                    div()
                                        .px(px(10.))
                                        .py(px(6.))
                                        .rounded(px(9.))
                                        .bg(c::editor_dark())
                                        .border_1()
                                        .border_color(tel.tier.accent().opacity(0.6))
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(15.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(tel.tier.accent())
                                                .child(format!("{} XP", tel.total_xp)),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(9.))
                                                .text_color(c::text_subtle())
                                                .child(format!(
                                                    "{}% COMPLIANT",
                                                    tel.compliance_pct
                                                )),
                                        ),
                                ),
                        )
                        .child(ui::hud_gauge(tel.tier_ratio, 14, tel.tier.accent(), 7.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(c::text_muted())
                                .child(format!(
                                    "{}/{} shipped · {} active · {} ready",
                                    tel.shipped, tel.total, tel.in_progress, tel.ready
                                ))
                                .child(div().text_color(tel.tier.accent()).child(xp_note)),
                        ),
                ),
            ))
            // 2. Subsystems Telemetry Row
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(ui::stat_tile(
                        "BEADS",
                        format!("{}%", tel.completion_pct),
                        c::accent(),
                    ))
                    .child(ui::stat_tile(
                        "ERRORS",
                        format!("{diag_errors}"),
                        if diag_errors > 0 {
                            c::red()
                        } else {
                            c::green()
                        },
                    ))
                    .child(ui::stat_tile(
                        "GIT",
                        format!("{git_dirty}"),
                        if git_dirty > 0 {
                            c::yellow()
                        } else {
                            c::green()
                        },
                    ))
                    .child(ui::stat_tile(
                        "THREADS",
                        format!("{}", self.sessions.len()),
                        c::blue(),
                    )),
            )
            // 3. Live Triad Roster
            .child(ui::section_header(
                "LIVE TRIAD ROSTER",
                Some(if tel.convoy_running {
                    format!("{} workers live", tel.convoy_active)
                } else {
                    "Standby".into()
                }),
            ))
            .child(div().flex().flex_col().gap(px(8.)).children(
                tel.triad.into_iter().enumerate().map(|(ix, seat)| {
                    ui::hud_card(seat.accent, seat.is_live).child(
                        div()
                            .px(px(12.))
                            .py(px(10.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(if seat.is_live {
                                                motion::pulse_dot(("triad-dot", ix), seat.accent)
                                            } else {
                                                motion::dot(seat.accent.opacity(0.65))
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(c::text())
                                                    .child(seat.role),
                                            )
                                            .child(
                                                div()
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(c::editor_dark())
                                                    .font_family(MONO)
                                                    .text_size(px(9.))
                                                    .text_color(seat.accent)
                                                    .child(format!(
                                                        "{} · {}",
                                                        seat.callsign, seat.provider
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(11.))
                                            .text_color(c::text_muted())
                                            .truncate()
                                            .child(match (&seat.active_bead, &seat.active_tool) {
                                                (Some(bid), Some(tool)) => {
                                                    format!("{bid} · tool: {tool}")
                                                }
                                                (Some(bid), None) => format!("Hooked: {bid}"),
                                                _ => format!(
                                                    "{} shipped · Ready for dispatch",
                                                    seat.closed_count
                                                ),
                                            }),
                                    ),
                            )
                            .child(ui::hud_badge(
                                ("triad-st", ix),
                                seat.phase
                                    .as_deref()
                                    .map(|p| convoy_phase_badge(p).0)
                                    .unwrap_or(if seat.is_live { "LIVE" } else { "IDLE" }),
                                seat.accent,
                                seat.is_live,
                            )),
                    )
                }),
            ))
            // 4. Convoy Quick Control Card
            .child(
                ui::hud_card(
                    if tel.convoy_running {
                        c::green()
                    } else {
                        c::purple()
                    },
                    tel.convoy_running,
                )
                .child(
                    div()
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(c::text())
                                        .child("Autonomous Convoy"),
                                )
                                .child(ui::hud_badge(
                                    "home-convoy-b",
                                    if tel.convoy_running {
                                        "RUNNING"
                                    } else if tel.convoy_paused {
                                        "PAUSED"
                                    } else {
                                        "STANDBY"
                                    },
                                    if tel.convoy_running {
                                        c::green()
                                    } else if tel.convoy_paused {
                                        c::yellow()
                                    } else {
                                        c::text_subtle()
                                    },
                                    tel.convoy_running,
                                )),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(c::text_muted())
                                .child(format!(
                                    "{} active · {} completed · {} unread mail",
                                    tel.convoy_active, tel.convoy_completed, tel.unread_mail
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .when(!tel.convoy_running && !tel.convoy_paused, |row| {
                                    row.child(
                                        ui::pill_button(
                                            "home-convoy-start",
                                            "Launch Convoy",
                                            c::accent(),
                                            true,
                                        )
                                        .flex_1()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_convoy_action(
                                                        json!({
                                                            "workspace": ws,
                                                            "action": "start",
                                                            "provider": "triad",
                                                            "max_parallel": 3,
                                                            "isolate_worktrees": true,
                                                            "auto_close": true,
                                                        }),
                                                        "Convoy launched.".into(),
                                                        cx,
                                                    );
                                                }
                                            }),
                                        ),
                                    )
                                })
                                .when(tel.convoy_running, |row| {
                                    row.child(
                                        ui::pill_button(
                                            "home-convoy-pause",
                                            "Pause",
                                            c::yellow(),
                                            false,
                                        )
                                        .flex_1()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_convoy_action(
                                                    json!({ "workspace": ws, "action": "pause" }),
                                                    "Convoy paused.".into(),
                                                    cx,
                                                );
                                                }
                                            }),
                                        ),
                                    )
                                })
                                .when(tel.convoy_paused, |row| {
                                    row.child(
                                        ui::pill_button(
                                            "home-convoy-resume",
                                            "Resume",
                                            c::green(),
                                            true,
                                        )
                                        .flex_1()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_convoy_action(
                                                    json!({ "workspace": ws, "action": "resume" }),
                                                    "Convoy resumed.".into(),
                                                    cx,
                                                );
                                                }
                                            }),
                                        ),
                                    )
                                })
                                .when(tel.convoy_running || tel.convoy_paused, |row| {
                                    row.child(
                                        ui::pill_button(
                                            "home-convoy-stop",
                                            "Stop",
                                            c::red(),
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_convoy_action(
                                                    json!({ "workspace": ws, "action": "stop" }),
                                                    "Convoy stop requested.".into(),
                                                    cx,
                                                );
                                                }
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    ui::pill_button(
                                        "home-open-beads",
                                        "Mission Control →",
                                        c::purple(),
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            bridge::haptic_tap();
                                            this.tab = MobileTab::Beads;
                                            this.beads_sub = BeadsSubTab::Convoy;
                                            this.fetch_beads();
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                ),
            )
            // 5. Active Quests
            .child(ui::section_header(
                "ACTIVE QUESTS",
                Some(format!("{} open", active_quests.len())),
            ))
            .when(active_quests.is_empty(), |col| {
                col.child(ui::empty_card(
                    "Quest Queue Clear",
                    "Create a Bead in Mission Control or start a conversation in Chat.",
                ))
            })
            .children(active_quests.into_iter().enumerate().map(|(ix, b)| {
                let bid = b["id"].as_str().unwrap_or("").to_string();
                let title = b["title"].as_str().unwrap_or(&bid).to_string();
                let prio = b["priority"]
                    .as_u64()
                    .map(|n| n as u8)
                    .or_else(|| {
                        b["priority"]
                            .as_str()
                            .and_then(|s| s.trim_start_matches(['p', 'P']).parse::<u8>().ok())
                    })
                    .unwrap_or(2);
                let status = b["status"].as_str().unwrap_or("open");
                let prio_col = match prio {
                    0 => c::red(),
                    1 => c::yellow(),
                    _ => c::blue(),
                };
                let bid_work = bid.clone();
                let title_work = title.clone();
                let bid_ho = bid.clone();
                let title_ho = title.clone();

                div()
                    .w_full()
                    .p(px(12.))
                    .rounded(px(11.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(if status == "in_progress" {
                        c::accent().opacity(0.7)
                    } else {
                        c::border()
                    })
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .bg(prio_col.opacity(0.18))
                                            .font_family(MONO)
                                            .text_size(px(10.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(prio_col)
                                            .child(format!("P{prio}")),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(11.))
                                            .text_color(c::text_subtle())
                                            .child(bid.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(if status == "in_progress" {
                                        c::accent()
                                    } else {
                                        c::green()
                                    })
                                    .child(if status == "in_progress" {
                                        "IN PROGRESS"
                                    } else {
                                        "READY"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                ui::pill_button(("hq-work", ix), "Work in Chat", c::accent(), true)
                                    .py(px(6.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.work_bead_in_chat(
                                            bid_work.clone(),
                                            title_work.clone(),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                ui::pill_button(("hq-ho", ix), "Handoff", c::purple(), false)
                                    .py(px(6.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        bridge::haptic_tap();
                                        this.handoff_draft = Some(HandoffDraft {
                                            bead_id: bid_ho.clone(),
                                            bead_title: title_ho.clone(),
                                            to_agent: "codex".into(),
                                            to_role: "specialist".into(),
                                            note: String::new(),
                                        });
                                        this.tab = MobileTab::Beads;
                                        this.beads_sub = BeadsSubTab::Queue;
                                        cx.notify();
                                    })),
                            ),
                    )
            }))
            .into_any_element()
    }

    // ─────────────────────────────────────────────────────────────────────────
    // 3. Chat Tab (Desktop Agent Panel Mirror)
    // ─────────────────────────────────────────────────────────────────────────

    fn render_tool_card(
        &self,
        ix: usize,
        name: &str,
        target: &str,
        input: &str,
        detail: &str,
        status: &str,
        cx: &Context<Self>,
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
        let running = status == "running";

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
            .flex_shrink_0()
            .rounded(px(10.))
            .bg(c::surface())
            .border_1()
            .border_color(if running { c::accent() } else { c::border() })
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
                    .child(if running {
                        motion::pulse_dot(("tool-dot", ix), dot_color)
                    } else {
                        motion::dot(dot_color)
                    })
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
                            .truncate()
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
                            .font_family(MONO)
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c::text_subtle())
                            .child(if expanded { "v" } else { ">" }),
                    ),
            );

        let show_body = expanded || (is_edit && !detail.is_empty());
        if show_body {
            let limit = if expanded { 90 } else { 6 };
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
                        .child(
                            div()
                                .flex_1()
                                .text_color(c::text())
                                .child(target.to_string()),
                        ),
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
                    body = body.child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .text_color(col)
                            .child(line.to_string()),
                    );
                }
            }
            card = card.child(body);
        }

        card.into_any_element()
    }

    fn render_interaction_card(
        &self,
        pi: usize,
        req: &PendingInteraction,
        cx: &Context<Self>,
    ) -> AnyElement {
        let req_id = req.id.clone();
        ui::hud_card(c::accent(), true)
            .child(
                div()
                    .p(px(12.))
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
                    .child(div().flex().flex_wrap().gap(px(6.)).children(
                        req.choices.iter().enumerate().map(|(ci, (cid, lbl))| {
                            let rid = req_id.clone();
                            let cid = cid.clone();
                            ui::pill_button(
                                ("m-choice", pi * 16 + ci),
                                lbl.clone(),
                                c::accent(),
                                ci == 0,
                            )
                            .py(px(7.))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.respond_interaction(rid.clone(), cid.clone(), cx);
                                },
                            ))
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_chat_tab(&self, kb_h: f32, cx: &Context<Self>) -> AnyElement {
        let provider = self.active_provider();
        let model_label = self
            .selected_model
            .clone()
            .unwrap_or_else(|| format!("{provider} · model"));

        // Horizontal session strip + New + Model Picker
        let session_strip = div()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .id("chat-sess-row")
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .children(self.sessions.iter().take(10).enumerate().map(|(ix, s)| {
                        let active = self.active_session_id.as_deref() == Some(s.id.as_str());
                        let sid = s.id.clone();
                        let label = if s.title.is_empty() {
                            folder_name(&s.workspace)
                        } else if s.title.chars().count() > 17 {
                            let mut truncated: String = s.title.chars().take(16).collect();
                            truncated.push('…');
                            truncated
                        } else {
                            s.title.clone()
                        };
                        div()
                            .id(("cs-chip", ix))
                            .flex_none()
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(8.))
                            .bg(if active {
                                c::element_selected()
                            } else {
                                c::editor_dark()
                            })
                            .border_1()
                            .border_color(if active { c::accent() } else { c::border() })
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                bridge::haptic_tap();
                                this.active_session_id = Some(sid.clone());
                                this.persist_connection();
                                this.fetch_replay(sid.clone());
                                this.fetch_beads();
                                cx.notify();
                            }))
                            .child(if s.running {
                                motion::pulse_dot(("cs-dot", ix), c::accent())
                            } else {
                                motion::dot(if active { c::green() } else { c::text_subtle() })
                            })
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if active { c::text() } else { c::text_muted() })
                                    .child(label),
                            )
                    })),
            )
            .child(
                div()
                    .id("chat-model-btn")
                    .flex_none()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(8.))
                    .bg(if self.model_sheet_open {
                        c::element_selected()
                    } else {
                        c::element()
                    })
                    .border_1()
                    .border_color(if self.model_sheet_open {
                        c::accent()
                    } else {
                        c::border_strong()
                    })
                    .font_family(MONO)
                    .text_size(px(10.))
                    .text_color(c::text())
                    .on_click(cx.listener(|this, _, _, cx| {
                        bridge::haptic_tap();
                        this.model_sheet_open = !this.model_sheet_open;
                        if this.model_sheet_open {
                            let prov = this.active_provider();
                            this.fetch_models(prov);
                        }
                        cx.notify();
                    }))
                    .child(model_label),
            )
            .child(
                div()
                    .id("chat-new-btn")
                    .flex_none()
                    .px(px(9.))
                    .py(px(5.))
                    .rounded(px(8.))
                    .bg(c::accent())
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c::contrast_fg(c::accent()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        bridge::haptic_tap();
                        this.session_sheet_open = !this.session_sheet_open;
                        if this.session_sheet_open {
                            this.fetch_projects();
                            this.fetch_sessions();
                        }
                        cx.notify();
                    }))
                    .child("+ New"),
            );

        // Pinned Bead & Convoy Strip
        let tel = compute_home_telemetry(self.beads.as_ref());
        let pinned_bead = self
            .beads
            .as_ref()
            .and_then(|b| b.snapshot.get("hooks"))
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|h| str_field(h, "beadId", "bead_id"))
            .map(str::to_owned);

        let bead_strip = if pinned_bead.is_some() || tel.convoy_running || tel.unread_mail > 0 {
            Some(
                div()
                    .id("chat-bead-strip")
                    .w_full()
                    .px(px(12.))
                    .py(px(6.))
                    .bg(c::editor_dark())
                    .border_b_1()
                    .border_color(c::border())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        bridge::haptic_tap();
                        this.tab = MobileTab::Beads;
                        this.fetch_beads();
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .flex_1()
                            .child(if tel.convoy_running {
                                motion::pulse_dot("strip-cv-dot", c::green())
                            } else {
                                motion::dot(c::purple())
                            })
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(c::text_muted())
                                    .truncate()
                                    .child(match &pinned_bead {
                                        Some(bid) => format!("Hooked Bead: {bid}"),
                                        None if tel.convoy_running => {
                                            format!("Convoy Live · {} workers", tel.convoy_active)
                                        }
                                        None => "Beads Mission Control".to_string(),
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when(tel.unread_mail > 0, |row| {
                                row.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(c::yellow_tint())
                                        .font_family(MONO)
                                        .text_size(px(10.))
                                        .text_color(c::yellow())
                                        .child(format!("{} mail", tel.unread_mail)),
                                )
                            })
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(c::accent())
                                    .child("Beads →"),
                            ),
                    ),
            )
        } else {
            None
        };

        // Optional inline Model Picker sheet
        let model_sheet = if self.model_sheet_open {
            Some(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .bg(c::elevated())
                    .border_b_1()
                    .border_color(c::accent().opacity(0.65))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c::accent())
                                    .child(format!(
                                        "SELECT MODEL ({})",
                                        provider.to_ascii_uppercase()
                                    )),
                            )
                            .child(
                                div()
                                    .id("model-sheet-close")
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .bg(c::element())
                                    .text_size(px(11.))
                                    .text_color(c::text_muted())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.model_sheet_open = false;
                                        cx.notify();
                                    }))
                                    .child("Close"),
                            ),
                    )
                    .when(
                        self.models_provider != provider || self.available_models.is_empty(),
                        |col| {
                            col.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(c::text_subtle())
                                    .child(format!("Loading models for {provider} from desktop…")),
                            )
                        },
                    )
                    .when(self.models_provider == provider, |col| {
                        col.child(div().flex().flex_wrap().gap(px(6.)).children(
                            self.available_models.iter().enumerate().map(|(ix, m)| {
                                let mid = m.id.clone();
                                let active = self.selected_model.as_deref() == Some(m.id.as_str());
                                ui::pill_button(
                                    ("mdl-pick", ix),
                                    if m.label.is_empty() {
                                        m.id.clone()
                                    } else {
                                        m.label.clone()
                                    },
                                    c::accent(),
                                    active,
                                )
                                .py(px(6.))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.select_model(mid.clone(), cx);
                                    },
                                ))
                            }),
                        ))
                    }),
            )
        } else {
            None
        };

        // Main Transcript Feed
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
                ui::hud_card(c::accent(), false).child(
                    div()
                        .p(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c::text())
                                .child("What are we building today?"),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(c::text_muted())
                                .child("Send a prompt to your desktop VelumCode agent, steer mid-flight turns, review diffs, or switch models above."),
                        ),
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
                                .child(format!("→ Steered: {text}")),
                        );
                    }
                    ChatEntry::Assistant(text) => {
                        feed = feed.child(
                            div()
                                .w_full()
                                .px(px(4.))
                                .py(px(2.))
                                .child(markdown::render_markdown(text)),
                        );
                    }
                    ChatEntry::Thinking(text) => {
                        let preview: String = text.chars().take(200).collect();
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

        // Live streaming activity shimmer bar
        if self.replay.running {
            let act_text = self
                .replay
                .activity
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Agent streaming on desktop…".into());
            feed = feed.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .rounded(px(10.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::accent().opacity(0.6))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(motion::sweep_line("chat-live-sweep", c::accent()))
                    .child(
                        div()
                            .px(px(11.))
                            .py(px(8.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(motion::pulse_dot("chat-live-dot", c::accent()))
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(11.))
                                            .text_color(c::accent())
                                            .truncate()
                                            .child(act_text),
                                    ),
                            )
                            .when_some(self.replay.context_pct, |row, pct| {
                                row.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(c::editor_dark())
                                        .font_family(MONO)
                                        .text_size(px(10.))
                                        .text_color(if pct > 80 {
                                            c::yellow()
                                        } else {
                                            c::text_subtle()
                                        })
                                        .child(format!("CTX {pct}%")),
                                )
                            }),
                    ),
            );
        }

        // Pending desktop approvals / clarify cards
        for (pi, req) in self.replay.pending.iter().enumerate() {
            feed = feed.child(self.render_interaction_card(pi, req, cx));
        }

        // Desktop-style floating composer
        let focused = self.active_field == Some(ActiveField::Composer);
        let composer_shown = if self.composer_input.is_empty() {
            if self.replay.running {
                "Type a steering note to guide this turn…".to_string()
            } else {
                "Message your VelumCode agent…".to_string()
            }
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
                    .border_color(if focused {
                        c::accent()
                    } else {
                        c::border_strong()
                    })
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
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.focus_field(ActiveField::Composer, cx);
                            }))
                            .child(div().min_w_0().child(composer_shown))
                            .when(focused, |row| row.child(ui::caret_bar())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .when(focused || kb_h > 40.0, |row| {
                                        row.child(
                                            div()
                                                .id("m-kb-hide")
                                                .size(px(30.))
                                                .rounded(px(8.))
                                                .bg(c::surface())
                                                .border_1()
                                                .border_color(c::border())
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(14.))
                                                .text_color(c::text_muted())
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.blur_keyboard(cx);
                                                }))
                                                .child("↓"),
                                        )
                                    })
                                    .when_some(self.replay.context_pct, |row, pct| {
                                        row.child(
                                            div()
                                                .px(px(7.))
                                                .py(px(4.))
                                                .rounded(px(6.))
                                                .bg(c::editor_dark())
                                                .font_family(MONO)
                                                .text_size(px(10.))
                                                .text_color(c::text_subtle())
                                                .child(format!("CTX {pct}%")),
                                        )
                                    })
                                    .when(self.replay.running, |row| {
                                        row.child(
                                            ui::pill_button("m-stop-btn", "Stop", c::red(), false)
                                                .py(px(6.))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.stop_active(cx);
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .when(self.replay.running, |row| {
                                        row.child(
                                            ui::pill_button(
                                                "m-steer-btn",
                                                "Steer",
                                                c::accent(),
                                                false,
                                            )
                                            .py(px(7.))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.send_or_steer(true, cx);
                                                }),
                                            ),
                                        )
                                    })
                                    .child(
                                        ui::pill_button("m-send-btn", "Send", c::accent(), true)
                                            .px(px(16.))
                                            .py(px(7.))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.send_or_steer(false, cx);
                                            })),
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
            .child(session_strip)
            .when_some(bead_strip, |col, strip| col.child(strip))
            .when_some(model_sheet, |col, sheet| col.child(sheet))
            .child(feed)
            .child(composer)
            .into_any_element()
    }

    // ─────────────────────────────────────────────────────────────────────────
    // 4. Beads Tab (Desktop Beads Mission Control Mirror)
    // ─────────────────────────────────────────────────────────────────────────

    fn render_beads_tab(&self, cx: &Context<Self>) -> AnyElement {
        let tel = compute_home_telemetry(self.beads.as_ref());
        let mail_label = if tel.unread_mail > 0 {
            format!("Mail ({})", tel.unread_mail)
        } else {
            "Mail".to_string()
        };

        let sub_bar = div()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .flex()
            .gap(px(6.))
            .child(
                ui::segment_pill("bsub-q", "Queue", self.beads_sub == BeadsSubTab::Queue).on_click(
                    cx.listener(|this, _, _, cx| {
                        bridge::haptic_tap();
                        this.beads_sub = BeadsSubTab::Queue;
                        cx.notify();
                    }),
                ),
            )
            .child(
                ui::segment_pill("bsub-c", "Convoy", self.beads_sub == BeadsSubTab::Convoy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        bridge::haptic_tap();
                        this.beads_sub = BeadsSubTab::Convoy;
                        cx.notify();
                    })),
            )
            .child(
                ui::segment_pill("bsub-m", mail_label, self.beads_sub == BeadsSubTab::Mail)
                    .on_click(cx.listener(|this, _, _, cx| {
                        bridge::haptic_tap();
                        this.beads_sub = BeadsSubTab::Mail;
                        cx.notify();
                    })),
            );

        let content: AnyElement = match self.beads_sub {
            BeadsSubTab::Queue => self.render_beads_queue(cx),
            BeadsSubTab::Convoy => self.render_beads_convoy(cx),
            BeadsSubTab::Mail => self.render_beads_mail(cx),
        };

        div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(sub_bar)
            .child(content)
            .into_any_element()
    }

    fn render_beads_queue(&self, cx: &Context<Self>) -> AnyElement {
        let empty = Vec::new();
        let all_beads = self
            .beads
            .as_ref()
            .and_then(|b| b.snapshot.get("beads"))
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        let explicit_ready = self
            .beads
            .as_ref()
            .and_then(|b| b.snapshot.get("ready"))
            .and_then(Value::as_array)
            .filter(|arr| !arr.is_empty());

        let ready_count = explicit_ready.map(|arr| arr.len()).unwrap_or_else(|| {
            all_beads
                .iter()
                .filter(|b| matches!(b["status"].as_str(), Some("open") | Some("ready")))
                .count()
        });
        let prog_count = all_beads
            .iter()
            .filter(|b| b["status"].as_str() == Some("in_progress"))
            .count();
        let closed_count = all_beads
            .iter()
            .filter(|b| b["status"].as_str() == Some("closed"))
            .count();

        let items: Vec<&Value> = match self.beads_filter {
            BeadsFilter::Ready => {
                if let Some(arr) = explicit_ready {
                    arr.iter().take(40).collect()
                } else {
                    all_beads
                        .iter()
                        .filter(|b| matches!(b["status"].as_str(), Some("open") | Some("ready")))
                        .take(40)
                        .collect()
                }
            }
            BeadsFilter::InProgress => all_beads
                .iter()
                .filter(|b| b["status"].as_str() == Some("in_progress"))
                .take(40)
                .collect(),
            BeadsFilter::Closed => all_beads
                .iter()
                .filter(|b| b["status"].as_str() == Some("closed"))
                .take(40)
                .collect(),
        };

        let filter_pill = |id: &'static str, label: String, f: BeadsFilter| {
            let active = self.beads_filter == f;
            ui::pill_button(id, label, c::accent(), active)
                .py(px(6.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    bridge::haptic_tap();
                    this.beads_filter = f;
                    cx.notify();
                }))
        };

        let handoff_targets: &[(&str, &str, &str)] = &[
            ("muse", "orchestrator", "Orchestrator · muse"),
            ("antigravity", "workhorse", "Workhorse · agy"),
            ("codex", "specialist", "Specialist · codex"),
            ("claude", "specialist", "Claude"),
            ("hermes", "workhorse", "Hermes"),
        ];

        div()
            .id("beads-queue-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(10.))
            // Quick-create bead input
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div().flex_1().min_w_0().child(self.render_input_box(
                            "fld-new-bead",
                            &self.new_bead_input,
                            "Quick-add bead title…",
                            ActiveField::NewBeadTitle,
                            cx,
                        )),
                    )
                    .child(
                        ui::pill_button("btn-add-bead", "+ Add", c::accent(), true)
                            .py(px(10.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.create_quick_bead(cx);
                            })),
                    ),
            )
            // Filter pills
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(filter_pill("bf-ready", format!("Ready ({ready_count})"), BeadsFilter::Ready))
                    .child(filter_pill("bf-prog", format!("Active ({prog_count})"), BeadsFilter::InProgress))
                    .child(filter_pill("bf-closed", format!("Done ({closed_count})"), BeadsFilter::Closed)),
            )
            // Inline Handoff Sheet
            .when_some(self.handoff_draft.clone(), |col, draft| {
                col.child(
                    ui::hud_card(c::purple(), true).child(
                        div()
                            .p(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(9.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c::purple())
                                            .child(format!("HANDOFF {}", draft.bead_id)),
                                    )
                                    .child(
                                        div()
                                            .id("ho-cancel-x")
                                            .text_size(px(12.))
                                            .text_color(c::text_subtle())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.handoff_draft = None;
                                                cx.notify();
                                            }))
                                            .child("Cancel"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c::text())
                                    .child(draft.bead_title.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .children(handoff_targets.iter().enumerate().map(
                                        |(ti, &(agent, role, lbl))| {
                                            let selected = draft.to_agent == agent;
                                            ui::pill_button(
                                                ("ho-tgt", ti),
                                                lbl,
                                                c::purple(),
                                                selected,
                                            )
                                            .py(px(5.))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                bridge::haptic_tap();
                                                if let Some(d) = this.handoff_draft.as_mut() {
                                                    d.to_agent = agent.to_string();
                                                    d.to_role = role.to_string();
                                                }
                                                cx.notify();
                                            }))
                                        },
                                    )),
                            )
                            .child(self.render_input_box(
                                "fld-ho-note",
                                &draft.note,
                                "Handoff note: what's done, next steps, blockers…",
                                ActiveField::HandoffNote,
                                cx,
                            ))
                            .child(
                                ui::pill_button("btn-ho-send", "Send Handoff", c::purple(), true)
                                    .w_full()
                                    .py(px(10.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit_handoff(cx);
                                    })),
                            ),
                    ),
                )
            })
            // Empty state
            .when(items.is_empty(), |col| {
                col.child(ui::empty_card(
                    "No Beads in this filter",
                    "Add a task above or switch filter pills to view Ready / In Progress / Closed beads.",
                ))
            })
            // Bead cards
            .children(items.into_iter().enumerate().map(|(ix, b)| {
                let bid = b["id"].as_str().unwrap_or("").to_string();
                let title = b["title"].as_str().unwrap_or(&bid).to_string();
                let status = b["status"].as_str().unwrap_or("open");
                let kind = b["kind"].as_str().unwrap_or("task");
                let prio = b["priority"]
                    .as_u64()
                    .map(|n| n as u8)
                    .or_else(|| {
                        b["priority"]
                            .as_str()
                            .and_then(|s| s.trim_start_matches(['p', 'P']).parse::<u8>().ok())
                    })
                    .unwrap_or(2);
                let assignee = b["assignee"].as_str().unwrap_or("").to_string();
                let labels: Vec<String> = b["labels"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let latest_handoff = b["handoffs"].as_array().and_then(|hs| hs.last()).map(|h| {
                    let from = h["from"].as_str().unwrap_or("?");
                    let to = h["to"].as_str().unwrap_or("?");
                    let note = h["note"].as_str().unwrap_or("");
                    if note.is_empty() {
                        format!("Handoff: {from} → {to}")
                    } else {
                        format!("Handoff: {from} → {to} · {note}")
                    }
                });

                let prio_col = match prio {
                    0 => c::red(),
                    1 => c::yellow(),
                    2 => c::blue(),
                    _ => c::text_subtle(),
                };

                let bid_work = bid.clone();
                let title_work = title.clone();
                let bid_ho = bid.clone();
                let title_ho = title.clone();
                let bid_esc = bid.clone();
                let bid_rel = bid.clone();
                let bid_cls = bid.clone();

                ui::hud_card(
                    if status == "in_progress" {
                        c::accent()
                    } else if status == "closed" {
                        c::green()
                    } else {
                        prio_col
                    },
                    status == "in_progress",
                )
                .child(
                    div()
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(7.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(
                                            div()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(prio_col.opacity(0.18))
                                                .font_family(MONO)
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(prio_col)
                                                .child(format!("P{prio}")),
                                        )
                                        .child(
                                            div()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(c::editor_dark())
                                                .font_family(MONO)
                                                .text_size(px(10.))
                                                .text_color(c::text_muted())
                                                .child(kind.to_string()),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(11.))
                                                .text_color(c::text_subtle())
                                                .child(bid.clone()),
                                        ),
                                )
                                .when(!assignee.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(10.))
                                            .text_color(c::accent())
                                            .child(format!("@{assignee}")),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c::text())
                                .child(title),
                        )
                        .when(!labels.is_empty(), |card| {
                            card.child(div().flex().flex_wrap().gap(px(4.)).children(
                                labels.into_iter().map(|lbl| {
                                    let lcol = if lbl.contains("escalat") {
                                        c::purple()
                                    } else if lbl.contains("handoff") {
                                        c::yellow()
                                    } else {
                                        c::text_muted()
                                    };
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(lcol.opacity(0.16))
                                        .font_family(MONO)
                                        .text_size(px(10.))
                                        .text_color(lcol)
                                        .child(lbl)
                                }),
                            ))
                        })
                        .when_some(latest_handoff, |card, lineage| {
                            card.child(
                                div()
                                    .px(px(8.))
                                    .py(px(5.))
                                    .rounded(px(6.))
                                    .bg(c::editor_dark())
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(c::purple())
                                    .child(lineage),
                            )
                        })
                        .when(status != "closed", |card| {
                            card.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(5.))
                                    .child(
                                        ui::pill_button(("b-wrk", ix), "Work", c::accent(), true)
                                            .px(px(10.))
                                            .py(px(5.))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.work_bead_in_chat(
                                                    bid_work.clone(),
                                                    title_work.clone(),
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        ui::pill_button(("b-ho", ix), "Handoff", c::purple(), false)
                                            .px(px(10.))
                                            .py(px(5.))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                bridge::haptic_tap();
                                                this.handoff_draft = Some(HandoffDraft {
                                                    bead_id: bid_ho.clone(),
                                                    bead_title: title_ho.clone(),
                                                    to_agent: "codex".into(),
                                                    to_role: "specialist".into(),
                                                    note: String::new(),
                                                });
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        ui::pill_button(
                                            ("b-esc", ix),
                                            "Escalate",
                                            c::yellow(),
                                            false,
                                        )
                                        .px(px(10.))
                                        .py(px(5.))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(ws) = this.active_workspace() {
                                                this.dispatch_beads_action(
                                                    json!({
                                                        "workspace": ws,
                                                        "action": "escalate",
                                                        "id": bid_esc.clone(),
                                                        "reason": "Escalated from Velum Mobile",
                                                    }),
                                                    format!("Escalated {bid_esc} to Specialist."),
                                                    cx,
                                                );
                                            }
                                        })),
                                    )
                                    .when(status == "in_progress", |row| {
                                        row.child(
                                            ui::pill_button(
                                                ("b-rel", ix),
                                                "Release",
                                                c::blue(),
                                                false,
                                            )
                                            .px(px(10.))
                                            .py(px(5.))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_beads_action(
                                                        json!({
                                                            "workspace": ws,
                                                            "action": "release",
                                                            "id": bid_rel.clone(),
                                                        }),
                                                        format!("Released {bid_rel}."),
                                                        cx,
                                                    );
                                                }
                                            })),
                                        )
                                    })
                                    .child(
                                        ui::pill_button(("b-cls", ix), "Close", c::green(), false)
                                            .px(px(10.))
                                            .py(px(5.))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_beads_action(
                                                        json!({
                                                            "workspace": ws,
                                                            "action": "close",
                                                            "id": bid_cls.clone(),
                                                        }),
                                                        format!("Closed {bid_cls}."),
                                                        cx,
                                                    );
                                                }
                                            })),
                                    ),
                            )
                        }),
                )
            }))
            .into_any_element()
    }

    fn render_beads_convoy(&self, cx: &Context<Self>) -> AnyElement {
        let convoy = self.beads.as_ref().and_then(|b| b.convoy.as_ref());
        let status = convoy
            .and_then(|cv| cv["status"].as_str())
            .unwrap_or("stopped");
        let running = status == "running";
        let paused = status == "paused";
        let completed = convoy
            .map(|cv| u64_field(cv, "completedCount", "completed_count"))
            .unwrap_or(0);
        let failed = convoy
            .map(|cv| u64_field(cv, "failedCount", "failed_count"))
            .unwrap_or(0);
        let active = convoy
            .map(|cv| u64_field(cv, "activeCount", "active_count"))
            .unwrap_or(0);
        let empty = Vec::new();
        let workers = convoy
            .and_then(|cv| cv["workers"].as_array())
            .unwrap_or(&empty);
        let total_w = workers.len().max((completed + failed + active) as usize);
        let ratio = if total_w == 0 {
            0.0
        } else {
            completed as f32 / total_w as f32
        };

        div()
            .id("beads-convoy-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(10.))
            // Convoy HUD Control Card
            .child(
                ui::hud_card(if running { c::green() } else { c::accent() }, running).child(
                    div()
                        .p(px(13.))
                        .flex()
                        .flex_col()
                        .gap(px(9.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(c::text())
                                        .child("Triad Convoy Runner"),
                                )
                                .child(ui::hud_badge(
                                    "cv-status-b",
                                    status.to_ascii_uppercase(),
                                    if running {
                                        c::green()
                                    } else if paused {
                                        c::yellow()
                                    } else {
                                        c::text_subtle()
                                    },
                                    running,
                                )),
                        )
                        .child(ui::hud_gauge(ratio, 12, c::green(), 6.0))
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(c::text_muted())
                                .child(format!(
                                    "{active} active · {completed} done · {failed} failed"
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .when(!running && !paused, |row| {
                                    row.child(
                                        ui::pill_button(
                                            "cv-start",
                                            "Start Convoy",
                                            c::accent(),
                                            true,
                                        )
                                        .flex_1()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(ws) = this.active_workspace() {
                                                this.dispatch_convoy_action(
                                                    json!({
                                                        "workspace": ws,
                                                        "action": "start",
                                                        "provider": "triad",
                                                        "max_parallel": 3,
                                                        "isolate_worktrees": true,
                                                        "auto_close": true,
                                                    }),
                                                    "Convoy started.".into(),
                                                    cx,
                                                );
                                            }
                                        })),
                                    )
                                })
                                .when(running, |row| {
                                    row.child(
                                        ui::pill_button("cv-pause", "Pause", c::yellow(), false)
                                            .flex_1()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_convoy_action(
                                                        json!({ "workspace": ws, "action": "pause" }),
                                                        "Convoy paused.".into(),
                                                        cx,
                                                    );
                                                }
                                            })),
                                    )
                                })
                                .when(paused, |row| {
                                    row.child(
                                        ui::pill_button("cv-resume", "Resume", c::green(), true)
                                            .flex_1()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_convoy_action(
                                                        json!({ "workspace": ws, "action": "resume" }),
                                                        "Convoy resumed.".into(),
                                                        cx,
                                                    );
                                                }
                                            })),
                                    )
                                })
                                .when(running || paused, |row| {
                                    row.child(
                                        ui::pill_button("cv-stop", "Stop", c::red(), false)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(ws) = this.active_workspace() {
                                                    this.dispatch_convoy_action(
                                                        json!({ "workspace": ws, "action": "stop" }),
                                                        "Convoy stopped.".into(),
                                                        cx,
                                                    );
                                                }
                                            })),
                                    )
                                }),
                        ),
                ),
            )
            // Convoy Dispatch Input Card
            .child(
                ui::hud_card(c::purple(), false).child(
                    div()
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(ui::section_header("CONVOY DISPATCH", None))
                        .child(div().flex().flex_wrap().gap(px(5.)).children(
                            DISPATCH_TARGETS.iter().enumerate().map(|(ti, &(tgt, lbl))| {
                                let active = self.convoy_dispatch_target == tgt;
                                ui::pill_button(("cv-tgt", ti), lbl, c::purple(), active)
                                    .px(px(9.))
                                    .py(px(4.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        bridge::haptic_tap();
                                        this.convoy_dispatch_target = tgt;
                                        cx.notify();
                                    }))
                            }),
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(div().flex_1().min_w_0().child(self.render_input_box(
                                    "fld-cv-disp",
                                    &self.convoy_dispatch_input,
                                    "Steer workers or request status…",
                                    ActiveField::ConvoyDispatch,
                                    cx,
                                )))
                                .child(
                                    ui::pill_button("btn-cv-disp", "Send", c::purple(), true)
                                        .py(px(10.))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.send_convoy_dispatch(cx);
                                        })),
                                ),
                        ),
                ),
            )
            // Live Workers List
            .child(ui::section_header(
                "CONVOY WORKERS",
                Some(format!("{} total", workers.len())),
            ))
            .when(workers.is_empty(), |col| {
                col.child(ui::empty_card(
                    "No Active Convoy Workers",
                    "Start a Convoy above to dispatch ready Beads across Orchestrator, Workhorse, and Specialist.",
                ))
            })
            .children(workers.iter().enumerate().map(|(ix, w)| {
                let bid = str_field(w, "beadId", "bead_id").unwrap_or("bead");
                let title = w["title"].as_str().unwrap_or(bid);
                let prov = w["provider"].as_str().unwrap_or("agent");
                let role = w["role"].as_str().unwrap_or("");
                let w_status = w["status"].as_str().unwrap_or("running");
                let phase = w["phase"].as_str().unwrap_or("active");
                let is_silent = bool_field(w, "isSilent", "is_silent");
                let active_tool = str_field(w, "activeTool", "active_tool");
                let last_line = str_field(w, "lastLine", "last_line").unwrap_or("");
                let is_live = w_status == "running";
                let (phase_lbl, phase_col) = if is_silent && is_live {
                    ("SILENT", c::yellow())
                } else {
                    convoy_phase_badge(phase)
                };

                ui::hud_card(phase_col, is_live).child(
                    div()
                        .p(px(11.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(c::accent())
                                                .child(bid.to_string()),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(10.))
                                                .text_color(c::text_subtle())
                                                .truncate()
                                                .child(if role.is_empty() {
                                                    prov.to_string()
                                                } else {
                                                    format!("{role} · {prov}")
                                                }),
                                        ),
                                )
                                .child(ui::hud_badge(("cv-w-b", ix), phase_lbl, phase_col, is_live)),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c::text())
                                .child(title.to_string()),
                        )
                        .when_some(active_tool, |card, tool| {
                            card.child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(c::accent())
                                    .child(format!("• tool: {tool}")),
                            )
                        })
                        .when(!last_line.is_empty(), |card| {
                            card.child(
                                div()
                                    .p(px(8.))
                                    .rounded(px(6.))
                                    .bg(c::editor_dark())
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(c::text_muted())
                                    .child(last_line.chars().take(180).collect::<String>()),
                            )
                        }),
                )
            }))
            .into_any_element()
    }

    fn render_beads_mail(&self, cx: &Context<Self>) -> AnyElement {
        let empty = Vec::new();
        let mail = self
            .beads
            .as_ref()
            .and_then(|b| b.snapshot.get("mail"))
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        let unread: Vec<&Value> = mail
            .iter()
            .filter(|m| !m["acked"].as_bool().unwrap_or(false))
            .collect();

        div()
            .id("beads-mail-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(ui::section_header(
                "AGENT MAILBOX",
                Some(format!("{} unread", unread.len())),
            ))
            .when(unread.is_empty(), |col| {
                col.child(ui::empty_card(
                    "Inbox Clear",
                    "All Beads agent mail and handoff notes have been acknowledged.",
                ))
            })
            .children(unread.into_iter().enumerate().map(|(ix, m)| {
                let mid = m["id"].as_str().unwrap_or("").to_string();
                let from = m["from"].as_str().unwrap_or("agent").to_string();
                let to = m["to"].as_str().unwrap_or("agent").to_string();
                let subject = m["subject"]
                    .as_str()
                    .unwrap_or("Handoff Notice")
                    .to_string();
                let body = m["body"].as_str().unwrap_or("").to_string();
                let bead_id = str_field(m, "beadId", "bead_id").map(str::to_owned);

                ui::hud_card(c::yellow(), true).child(
                    div()
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(7.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(c::yellow())
                                        .child(format!("{from} → {to}")),
                                )
                                .child(
                                    ui::pill_button(("mail-ack", ix), "Ack", c::green(), true)
                                        .px(px(11.))
                                        .py(px(5.))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(ws) = this.active_workspace() {
                                                this.dispatch_beads_action(
                                                    json!({
                                                        "workspace": ws,
                                                        "action": "ack_mail",
                                                        "mail_id": mid.clone(),
                                                    }),
                                                    "Mail acknowledged.".into(),
                                                    cx,
                                                );
                                            }
                                        })),
                                ),
                        )
                        .when_some(bead_id, |card, bid| {
                            card.child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(c::purple())
                                    .child(format!("Bead: {bid}")),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c::text())
                                .child(subject),
                        )
                        .when(!body.is_empty(), |card| {
                            card.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(c::text_muted())
                                    .child(body.chars().take(260).collect::<String>()),
                            )
                        }),
                )
            }))
            .into_any_element()
    }

    // ─────────────────────────────────────────────────────────────────────────
    // 5. Code Tab (Git / Diff + Terminal + Diagnostics)
    // ─────────────────────────────────────────────────────────────────────────

    fn render_code_tab(&self, cx: &Context<Self>) -> AnyElement {
        let prob_label = if self.diagnostics.is_empty() {
            "Problems".to_string()
        } else {
            format!("Problems ({})", self.diagnostics.len())
        };

        let sub_bar = div()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .flex()
            .gap(px(6.))
            .child(
                ui::segment_pill("csub-git", "Git", self.code_sub == CodeSubTab::Git).on_click(
                    cx.listener(|this, _, _, cx| {
                        bridge::haptic_tap();
                        this.code_sub = CodeSubTab::Git;
                        this.fetch_git_state();
                        cx.notify();
                    }),
                ),
            )
            .child(
                ui::segment_pill(
                    "csub-term",
                    "Terminal",
                    self.code_sub == CodeSubTab::Terminal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    bridge::haptic_tap();
                    this.code_sub = CodeSubTab::Terminal;
                    this.fetch_terminal();
                    cx.notify();
                })),
            )
            .child(
                ui::segment_pill(
                    "csub-prob",
                    prob_label,
                    self.code_sub == CodeSubTab::Problems,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    bridge::haptic_tap();
                    this.code_sub = CodeSubTab::Problems;
                    this.fetch_diagnostics();
                    cx.notify();
                })),
            );

        let body: AnyElement = match self.code_sub {
            CodeSubTab::Git => self.render_code_git(cx),
            CodeSubTab::Terminal => self.render_code_terminal(cx),
            CodeSubTab::Problems => self.render_code_problems(),
        };

        div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(sub_bar)
            .child(body)
            .into_any_element()
    }

    fn render_git_file_row(
        &self,
        id_prefix: &'static str,
        ix: usize,
        item: &GitFileItem,
        cx: &Context<Self>,
    ) -> AnyElement {
        let path_diff = item.path.clone();
        let path_act = item.path.clone();
        let staged = item.staged;
        let selected = self
            .selected_diff
            .as_ref()
            .is_some_and(|(p, s, _)| p == &item.path && *s == staged);
        let st_col = match item.status.as_str() {
            "A" | "added" | "?" | "untracked" => c::green(),
            "D" | "deleted" => c::red(),
            _ => c::yellow(),
        };

        div()
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(9.))
            .bg(if selected {
                c::element_selected()
            } else {
                c::surface()
            })
            .border_1()
            .border_color(if selected { c::accent() } else { c::border() })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .id((id_prefix, ix * 2))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        bridge::haptic_tap();
                        this.fetch_git_diff(path_diff.clone(), staged);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(st_col.opacity(0.18))
                            .font_family(MONO)
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(st_col)
                            .child(item.status.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO)
                            .text_size(px(12.))
                            .text_color(c::text())
                            .child(item.path.clone()),
                    ),
            )
            .child(
                ui::pill_button(
                    (id_prefix, ix * 2 + 1),
                    if staged { "Unstage" } else { "Stage" },
                    if staged { c::yellow() } else { c::green() },
                    false,
                )
                .px(px(9.))
                .py(px(4.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_git_action(
                        if staged { "unstage" } else { "stage" },
                        Some(path_act.clone()),
                        None,
                        cx,
                    );
                })),
            )
            .into_any_element()
    }

    fn render_code_git(&self, cx: &Context<Self>) -> AnyElement {
        let Some(gs) = self.git_state.as_ref() else {
            return div()
                .flex_1()
                .p(px(12.))
                .child(ui::empty_card(
                    "Git Workstation",
                    "Select an active session to inspect branch status, diffs, and commits.",
                ))
                .into_any_element();
        };

        div()
            .id("code-git-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(10.))
            // Branch & bulk actions card
            .child(
                ui::hud_card(if gs.clean { c::green() } else { c::yellow() }, false).child(
                    div()
                        .p(px(12.))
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
                                        .items_center()
                                        .gap(px(7.))
                                        .child(ui::icon_branch(c::accent()))
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(14.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(c::text())
                                                .child(gs.branch.clone()),
                                        ),
                                )
                                .child(ui::hud_badge(
                                    "git-st-b",
                                    if gs.clean { "CLEAN" } else { "MODIFIED" },
                                    if gs.clean { c::green() } else { c::yellow() },
                                    false,
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    ui::pill_button("git-stg-all", "Stage All", c::green(), false)
                                        .py(px(6.))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.run_git_action("stage_all", None, None, cx);
                                        })),
                                )
                                .child(
                                    ui::pill_button(
                                        "git-unstg-all",
                                        "Unstage All",
                                        c::yellow(),
                                        false,
                                    )
                                    .py(px(6.))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.run_git_action("unstage_all", None, None, cx);
                                        },
                                    )),
                                )
                                .child(
                                    ui::pill_button("git-ref", "Refresh", c::blue(), false)
                                        .py(px(6.))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            bridge::haptic_tap();
                                            this.fetch_git_state();
                                            cx.notify();
                                        })),
                                ),
                        ),
                ),
            )
            // Selected Diff Viewer
            .when_some(self.selected_diff.as_ref(), |col, (path, staged, diff)| {
                let mut diff_box = div()
                    .w_full()
                    .bg(c::editor_dark())
                    .py(px(6.))
                    .flex()
                    .flex_col()
                    .font_family(MONO)
                    .text_size(px(11.));
                for line in diff.lines().take(120) {
                    if line.starts_with("@@") {
                        diff_box = diff_box.child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .py(px(2.))
                                .bg(c::surface())
                                .text_color(c::accent())
                                .child(line.to_string()),
                        );
                    } else if line.starts_with('+') && !line.starts_with("+++") {
                        diff_box = diff_box.child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .bg(c::green_tint())
                                .text_color(c::green())
                                .child(line.to_string()),
                        );
                    } else if line.starts_with('-') && !line.starts_with("---") {
                        diff_box = diff_box.child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .bg(c::red_tint())
                                .text_color(c::red())
                                .child(line.to_string()),
                        );
                    } else {
                        diff_box = diff_box.child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .text_color(c::text_muted())
                                .child(line.to_string()),
                        );
                    }
                }
                col.child(
                    ui::hud_card(c::accent(), true)
                        .child(
                            div()
                                .px(px(10.))
                                .py(px(7.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(c::accent())
                                        .truncate()
                                        .child(format!(
                                            "{} ({})",
                                            path,
                                            if *staged { "staged" } else { "unstaged" }
                                        )),
                                )
                                .child(
                                    div()
                                        .id("git-diff-close")
                                        .text_size(px(11.))
                                        .text_color(c::text_subtle())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.selected_diff = None;
                                            cx.notify();
                                        }))
                                        .child("Hide"),
                                ),
                        )
                        .child(diff_box),
                )
            })
            // Staged files
            .when(!gs.staged.is_empty(), |col| {
                col.child(ui::section_header(
                    "STAGED",
                    Some(format!("{}", gs.staged.len())),
                ))
                .children(
                    gs.staged
                        .iter()
                        .enumerate()
                        .map(|(ix, f)| self.render_git_file_row("gs-stg", ix, f, cx)),
                )
            })
            // Unstaged files
            .when(!gs.unstaged.is_empty(), |col| {
                col.child(ui::section_header(
                    "UNSTAGED",
                    Some(format!("{}", gs.unstaged.len())),
                ))
                .children(
                    gs.unstaged
                        .iter()
                        .enumerate()
                        .map(|(ix, f)| self.render_git_file_row("gs-ust", ix, f, cx)),
                )
            })
            // Untracked files
            .when(!gs.untracked.is_empty(), |col| {
                col.child(ui::section_header(
                    "UNTRACKED",
                    Some(format!("{}", gs.untracked.len())),
                ))
                .children(
                    gs.untracked
                        .iter()
                        .enumerate()
                        .map(|(ix, f)| self.render_git_file_row("gs-unt", ix, f, cx)),
                )
            })
            // Commit Card
            .child(
                ui::hud_card(c::accent(), false).child(
                    div()
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(ui::section_header("COMMIT STAGED CHANGES", None))
                        .child(self.render_input_box(
                            "fld-git-msg",
                            &self.git_commit_input,
                            "Commit message…",
                            ActiveField::GitCommitMsg,
                            cx,
                        ))
                        .child(
                            ui::pill_button("btn-git-commit", "Commit", c::accent(), true)
                                .w_full()
                                .py(px(10.))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let msg = this.git_commit_input.trim().to_string();
                                    if msg.is_empty() {
                                        this.toast =
                                            Some(("Enter a commit message first.".into(), true));
                                        cx.notify();
                                        return;
                                    }
                                    this.git_commit_input.clear();
                                    this.blur_keyboard(cx);
                                    this.run_git_action("commit", None, Some(msg), cx);
                                })),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_code_terminal(&self, cx: &Context<Self>) -> AnyElement {
        let lines: Vec<&str> = self.terminal.output.lines().collect();
        let start = lines.len().saturating_sub(120);

        div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("code-term-scroll")
                    .flex_1()
                    .w_full()
                    .overflow_y_scroll()
                    .p(px(12.))
                    .child(
                        ui::hud_card(
                            if self.terminal.running {
                                c::accent()
                            } else {
                                c::green()
                            },
                            self.terminal.running,
                        )
                        .child(
                            div()
                                .px(px(10.))
                                .py(px(7.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(c::text_muted())
                                        .child("REMOTE TERMINAL"),
                                )
                                .child(ui::hud_badge(
                                    "term-st-b",
                                    if self.terminal.running {
                                        "RUNNING"
                                    } else {
                                        "READY"
                                    },
                                    if self.terminal.running {
                                        c::accent()
                                    } else {
                                        c::green()
                                    },
                                    self.terminal.running,
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_h(px(220.))
                                .p(px(10.))
                                .bg(c::editor_dark())
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .font_family(MONO)
                                .text_size(px(11.))
                                .when(lines.is_empty(), |box_el| {
                                    box_el.child(
                                        div().text_color(c::text_subtle()).child(
                                            "$ Run a command below on your desktop workspace…",
                                        ),
                                    )
                                })
                                .children(lines[start..].iter().map(|line| {
                                    let low = line.to_ascii_lowercase();
                                    let col = if low.contains("error") || low.contains("failed") {
                                        c::red()
                                    } else if low.contains("warning") {
                                        c::yellow()
                                    } else {
                                        c::text()
                                    };
                                    div().w_full().text_color(col).child((*line).to_string())
                                })),
                        ),
                    ),
            )
            // Command runner bar
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .bg(c::surface())
                    .border_t_1()
                    .border_color(c::border())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().child(self.render_input_box(
                        "fld-term-cmd",
                        &self.terminal_cmd_input,
                        "cargo test / git status / …",
                        ActiveField::TerminalCmd,
                        cx,
                    )))
                    .child(
                        ui::pill_button("btn-term-run", "Run", c::accent(), true)
                            .py(px(10.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_terminal_cmd(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_code_problems(&self) -> AnyElement {
        let mut sorted: Vec<&DiagnosticItem> = self.diagnostics.iter().collect();
        sorted.sort_by_key(|d| {
            if d.severity.eq_ignore_ascii_case("error") {
                0
            } else if d.severity.eq_ignore_ascii_case("warning") {
                1
            } else {
                2
            }
        });
        let errs = sorted
            .iter()
            .filter(|d| d.severity.eq_ignore_ascii_case("error"))
            .count();
        let warns = sorted
            .iter()
            .filter(|d| d.severity.eq_ignore_ascii_case("warning"))
            .count();

        div()
            .id("code-prob-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(9.))
            .child(ui::section_header(
                "LSP DIAGNOSTICS",
                Some(format!("{errs} errors · {warns} warnings")),
            ))
            .when(sorted.is_empty(), |col| {
                col.child(ui::empty_card(
                    "Zero Problems",
                    "No active compiler or LSP diagnostics reported for this workspace.",
                ))
            })
            .children(sorted.into_iter().map(|d| {
                let is_err = d.severity.eq_ignore_ascii_case("error");
                let col = if is_err {
                    c::red()
                } else if d.severity.eq_ignore_ascii_case("warning") {
                    c::yellow()
                } else {
                    c::blue()
                };
                div()
                    .w_full()
                    .p(px(11.))
                    .rounded(px(10.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(col.opacity(0.5))
                    .border_l_2()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(c::text_muted())
                                    .truncate()
                                    .child(format!("{}:{}", d.path, d.line)),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(col.opacity(0.18))
                                    .font_family(MONO)
                                    .text_size(px(9.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(col)
                                    .child(d.severity.to_ascii_uppercase()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c::text())
                            .child(d.message.clone()),
                    )
            }))
            .into_any_element()
    }

    // ─────────────────────────────────────────────────────────────────────────
    // 6. More Tab (Settings, Routines, Market & Self-Improvement)
    // ─────────────────────────────────────────────────────────────────────────

    fn render_more_tab(&self, cx: &Context<Self>) -> AnyElement {
        let sub_bar = div()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .flex()
            .gap(px(6.))
            .child(
                ui::segment_pill(
                    "msub-set",
                    "Settings",
                    self.more_sub == MoreSubTab::Settings,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    bridge::haptic_tap();
                    this.more_sub = MoreSubTab::Settings;
                    cx.notify();
                })),
            )
            .child(
                ui::segment_pill(
                    "msub-rtn",
                    "Routines",
                    self.more_sub == MoreSubTab::Routines,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    bridge::haptic_tap();
                    this.more_sub = MoreSubTab::Routines;
                    this.fetch_routines();
                    cx.notify();
                })),
            )
            .child(
                ui::segment_pill("msub-mkt", "Market", self.more_sub == MoreSubTab::Market)
                    .on_click(cx.listener(|this, _, _, cx| {
                        bridge::haptic_tap();
                        this.more_sub = MoreSubTab::Market;
                        this.fetch_market();
                        this.fetch_self_improve();
                        cx.notify();
                    })),
            );

        let body: AnyElement = match self.more_sub {
            MoreSubTab::Settings => self.render_settings_sub(cx),
            MoreSubTab::Routines => self.render_routines_sub(cx),
            MoreSubTab::Market => self.render_market_sub(cx),
        };

        div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(sub_bar)
            .child(body)
            .into_any_element()
    }

    fn render_settings_sub(&self, cx: &Context<Self>) -> AnyElement {
        let active_theme = c::current();
        let base_url = self
            .client
            .as_ref()
            .map(|cli| cli.base_url.clone())
            .unwrap_or_else(|| self.url_input.clone());
        let copy_url = base_url.clone();

        div()
            .id("m-settings-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(12.))
            // Live 5-Theme Picker
            .child(ui::section_header(
                "APPEARANCE · 5 DESKTOP THEMES",
                Some(active_theme.label().to_string()),
            ))
            .child(div().flex().flex_col().gap(px(7.)).children(
                AppTheme::ALL.iter().enumerate().map(|(ix, &theme)| {
                    let selected = active_theme == theme;
                    let swatches = theme.swatches();
                    div()
                        .id(("theme-pick", ix))
                        .w_full()
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(11.))
                        .bg(if selected {
                            c::element_selected()
                        } else {
                            c::surface()
                        })
                        .border_1()
                        .border_color(if selected { c::accent() } else { c::border() })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            bridge::haptic_tap();
                            c::set(theme);
                            this.persist_connection();
                            this.toast =
                                Some((format!("Theme switched to {}.", theme.label()), false));
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().flex().items_center().gap(px(3.)).children(
                                    swatches.into_iter().map(|col| {
                                        div()
                                            .size(px(12.))
                                            .rounded(px(3.))
                                            .bg(col)
                                            .border_1()
                                            .border_color(c::border_strong())
                                    }),
                                ))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(if selected {
                                            FontWeight::BOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(c::text())
                                        .child(theme.label()),
                                ),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(if selected {
                                    c::accent()
                                } else {
                                    c::text_subtle()
                                })
                                .child(if selected { "ACTIVE" } else { "Apply" }),
                        )
                }),
            ))
            // Connected Desktop Status Card
            .child(ui::section_header("CONNECTED DESKTOP", None))
            .child(
                ui::hud_card(
                    if self.full_control {
                        c::green()
                    } else {
                        c::yellow()
                    },
                    false,
                )
                .child(
                    div()
                        .p(px(13.))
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
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(c::text())
                                        .child(if self.computer_name.is_empty() {
                                            "VelumCode Desktop".to_string()
                                        } else {
                                            self.computer_name.clone()
                                        }),
                                )
                                .child(ui::hud_badge(
                                    "set-ctrl-b",
                                    if self.full_control {
                                        "FULL CONTROL"
                                    } else {
                                        "VIEW-ONLY"
                                    },
                                    if self.full_control {
                                        c::green()
                                    } else {
                                        c::yellow()
                                    },
                                    false,
                                )),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(c::text_muted())
                                .child(format!("Device: {}", self.device_name)),
                        )
                        .child(
                            div()
                                .p(px(8.))
                                .rounded(px(7.))
                                .bg(c::editor_dark())
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(c::accent())
                                .child(base_url),
                        )
                        .when(
                            self.client
                                .as_ref()
                                .is_some_and(|c| c.base_url == DEFAULT_USB_URL)
                                && self.tailscale_url.is_some(),
                            |card| {
                                let ts_target = self.tailscale_url.clone().unwrap_or_default();
                                card.child(
                                    ui::pill_button(
                                        "set-switch-ts",
                                        "Switch to Tailscale Wireless",
                                        c::green(),
                                        true,
                                    )
                                    .w_full()
                                    .py(px(9.))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            bridge::haptic_tap();
                                            this.try_switch_transport(ts_target.clone());
                                            this.toast = Some((
                                                "Switching to Tailscale HTTPS…".into(),
                                                false,
                                            ));
                                            cx.notify();
                                        },
                                    )),
                                )
                            },
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    ui::pill_button(
                                        "set-refresh",
                                        "Refresh All",
                                        c::accent(),
                                        true,
                                    )
                                    .flex_1()
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            bridge::haptic_tap();
                                            this.refresh_all();
                                            this.toast = Some((
                                                "Syncing all views from desktop…".into(),
                                                false,
                                            ));
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    ui::pill_button("set-copy-url", "Copy URL", c::blue(), false)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            bridge::haptic_tap();
                                            let ok = bridge::write_clipboard_text(&copy_url);
                                            this.toast = Some((
                                                if ok {
                                                    "Server URL copied.".into()
                                                } else {
                                                    "Clipboard unavailable.".into()
                                                },
                                                !ok,
                                            ));
                                            cx.notify();
                                        })),
                                ),
                        ),
                ),
            )
            // QR Re-pair & Disconnect
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        ui::pill_button(
                            "set-scan-qr",
                            "Scan New QR / Pair Another Desktop",
                            c::accent(),
                            false,
                        )
                        .w_full()
                        .py(px(11.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.start_qr_scan(cx);
                        })),
                    )
                    .child(
                        ui::pill_button("m-disconnect", "Disconnect", c::red(), false)
                            .w_full()
                            .py(px(11.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.disconnect(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_routines_sub(&self, cx: &Context<Self>) -> AnyElement {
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
            .child(ui::section_header(
                "SCHEDULED ROUTINES",
                Some(format!("{} installed", self.routines.len())),
            ))
            .when(self.routines.is_empty(), |col| {
                col.child(ui::empty_card(
                    "No Routines Installed",
                    "Switch to the Market sub-tab to 1-tap install a Routine Blueprint.",
                ))
            })
            .children(self.routines.iter().enumerate().map(|(ix, r)| {
                let running = self.routines_running.iter().any(|id| id == &r.id);
                let note_open = self.expanded_notepads.contains(&r.id);
                let rid_act = r.id.clone();
                let rid_note = r.id.clone();

                ui::hud_card(
                    if running {
                        c::accent()
                    } else {
                        c::border_strong()
                    },
                    running,
                )
                .child(
                    div()
                        .p(px(12.))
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
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .child(if running {
                                                    motion::pulse_dot(("rtn-dot", ix), c::accent())
                                                } else {
                                                    motion::dot(if r.enabled {
                                                        c::green()
                                                    } else {
                                                        c::text_subtle()
                                                    })
                                                })
                                                .child(
                                                    div()
                                                        .text_size(px(14.))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(c::text())
                                                        .truncate()
                                                        .child(r.name.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_size(px(11.))
                                                .text_color(c::accent())
                                                .child(format!(
                                                    "{} · {} runs",
                                                    r.cron, r.run_count
                                                )),
                                        ),
                                )
                                .child(
                                    ui::pill_button(
                                        ("m-rtn-act", ix),
                                        if running { "Stop" } else { "Run Now" },
                                        if running { c::red() } else { c::accent() },
                                        !running,
                                    )
                                    .py(px(7.))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if running {
                                                this.stop_routine(rid_act.clone(), cx);
                                            } else {
                                                this.run_routine(rid_act.clone(), cx);
                                            }
                                        },
                                    )),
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
                                    "- Hide Persistent Notepad"
                                } else {
                                    "+ View Persistent Notepad"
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
                        }),
                )
            }))
            .into_any_element()
    }

    fn render_market_sub(&self, cx: &Context<Self>) -> AnyElement {
        let si = &self.self_improve;
        let reflecting = !si.reflecting_sessions.is_empty();
        let filter = self.market_filter;

        let chip = |id: &'static str, label: &'static str, kind: Option<&'static str>| {
            let active = filter == kind;
            ui::pill_button(id, label, c::accent(), active)
                .py(px(5.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    bridge::haptic_tap();
                    this.market_filter = kind;
                    cx.notify();
                }))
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
            // Self-Improvement Loop HUD Card
            .child(
                ui::hud_card(c::purple(), reflecting).child(
                    div()
                        .p(px(13.))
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
                                    ui::pill_button(
                                        "m-si-reflect",
                                        if reflecting {
                                            "Reflecting…"
                                        } else {
                                            "Reflect & Learn"
                                        },
                                        c::purple(),
                                        true,
                                    )
                                    .py(px(6.))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.trigger_reflect(cx);
                                        },
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(11.))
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
                ),
            )
            // Market Filter Chips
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
                ui::hud_card(
                    if item.installed {
                        c::green()
                    } else {
                        c::border_strong()
                    },
                    false,
                )
                .child(
                    div()
                        .p(px(12.))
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
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .px(px(6.))
                                                .py(px(2.))
                                                .rounded(px(5.))
                                                .bg(c::editor_dark())
                                                .font_family(MONO)
                                                .text_size(px(10.))
                                                .text_color(c::accent())
                                                .child(item.badge.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c::text())
                                                .truncate()
                                                .child(item.name.clone()),
                                        ),
                                )
                                .child(
                                    ui::pill_button(
                                        ("m-mkt-inst", ix),
                                        if item.installed {
                                            "Installed"
                                        } else {
                                            "Install"
                                        },
                                        if item.installed {
                                            c::green()
                                        } else {
                                            c::accent()
                                        },
                                        !item.installed,
                                    )
                                    .py(px(6.))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.install_market_item(item_id.clone(), cx);
                                        },
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(c::text_muted())
                                .child(item.tagline.clone()),
                        ),
                )
            }))
            .into_any_element()
    }

    // ─────────────────────────────────────────────────────────────────────────
    // 7. Sessions & New Workspace Switcher Sheet
    // ─────────────────────────────────────────────────────────────────────────

    fn render_session_sheet(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .id("sess-sheet-scroll")
            .w_full()
            .max_h(px(420.))
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .bg(c::elevated())
            .border_b_1()
            .border_color(c::accent().opacity(0.65))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c::accent())
                            .child("WORKSPACES & SESSIONS"),
                    )
                    .child(
                        div()
                            .id("sess-sheet-close")
                            .px(px(9.))
                            .py(px(4.))
                            .rounded(px(7.))
                            .bg(c::element())
                            .text_size(px(11.))
                            .text_color(c::text_muted())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.session_sheet_open = false;
                                cx.notify();
                            }))
                            .child("Done"),
                    ),
            )
            // Active sessions
            .children(self.sessions.iter().take(8).enumerate().map(|(ix, s)| {
                let active = self.active_session_id.as_deref() == Some(s.id.as_str());
                let sid = s.id.clone();
                let folder = folder_name(&s.workspace);
                div()
                    .id(("sheet-sess", ix))
                    .w_full()
                    .px(px(11.))
                    .py(px(9.))
                    .rounded(px(9.))
                    .bg(if active {
                        c::element_selected()
                    } else {
                        c::surface()
                    })
                    .border_1()
                    .border_color(if active { c::accent() } else { c::border() })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        bridge::haptic_tap();
                        this.active_session_id = Some(sid.clone());
                        this.session_sheet_open = false;
                        this.persist_connection();
                        this.fetch_replay(sid.clone());
                        this.fetch_beads();
                        this.fetch_git_state();
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c::text())
                                    .truncate()
                                    .child(if s.title.is_empty() {
                                        folder.clone()
                                    } else {
                                        s.title.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(10.))
                                    .text_color(c::text_subtle())
                                    .child(format!("{} · {} · {} ev", s.provider, folder, s.count)),
                            ),
                    )
                    .child(if s.running {
                        motion::pulse_dot(("sh-s-dot", ix), c::accent())
                    } else {
                        motion::dot(if active { c::green() } else { c::text_subtle() })
                    })
            }))
            // Provider picker for new session
            .child(ui::section_header(
                "NEW CONVERSATION PROVIDER",
                Some(self.new_session_provider.to_string()),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(PROVIDERS.iter().enumerate().map(|(pi, &(pid, plbl))| {
                        let selected = self.new_session_provider == pid;
                        ui::pill_button(("new-prov", pi), plbl, c::accent(), selected)
                            .px(px(10.))
                            .py(px(5.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                bridge::haptic_tap();
                                this.new_session_provider = pid;
                                cx.notify();
                            }))
                    })),
            )
            // Recent projects list
            .when(!self.projects.is_empty(), |col| {
                col.child(ui::section_header("OPEN IN PROJECT", None))
                    .children(self.projects.iter().take(8).enumerate().map(|(ix, p)| {
                        let path = p.path.clone();
                        let provider = self.new_session_provider;
                        div()
                            .id(("sheet-proj", ix))
                            .w_full()
                            .px(px(11.))
                            .py(px(9.))
                            .rounded(px(9.))
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.create_session_in(path.clone(), provider, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c::text())
                                            .truncate()
                                            .child(p.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(10.))
                                            .text_color(c::text_subtle())
                                            .truncate()
                                            .child(p.path.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(7.))
                                    .bg(c::accent_soft())
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c::accent())
                                    .child(format!("+ {provider}")),
                            )
                    }))
            })
            .into_any_element()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Root Render Shell (Desktop-Style Top Chrome + Floating 5-Tab Dock)
// ─────────────────────────────────────────────────────────────────────────────

fn platform_safe_insets() -> (f32, f32) {
    #[cfg(target_os = "android")]
    {
        if let Some(platform) = gpui_mobile::android::jni::platform() {
            if let Some(win) = platform.primary_window() {
                let insets = win.safe_area_insets_logical();
                return (insets.top, insets.bottom);
            }
        }
        (48.0, 20.0)
    }
    #[cfg(not(target_os = "android"))]
    {
        let (top, bottom, _left, _right) = gpui_mobile::safe_area_insets();
        (top, bottom)
    }
}

impl Render for MobileApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (safe_top, safe_bottom) = platform_safe_insets();
        let top_pad = (safe_top + 6.0).max(48.0);
        let kb_h = gpui_mobile::keyboard_height();
        let bottom_pad = if kb_h > 40.0 {
            kb_h
        } else {
            (safe_bottom + 8.0).max(16.0)
        };

        let tel = compute_home_telemetry(self.beads.as_ref());
        let any_live = self.connected && (self.replay.running || tel.convoy_running);

        let active_title: SharedString = if !self.connected {
            "Connect Desktop".into()
        } else {
            self.active_session()
                .map(|s| {
                    if s.title.is_empty() {
                        folder_name(&s.workspace)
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

        let (status_label, status_color, status_live) = if !self.connected {
            ("OFFLINE", c::text_subtle(), false)
        } else if tel.convoy_running {
            ("CONVOY", c::purple(), true)
        } else if self.replay.running {
            ("RUNNING", c::accent(), true)
        } else if !self.full_control {
            ("READ-ONLY", c::yellow(), false)
        } else {
            ("NOMINAL", c::green(), false)
        };

        // Desktop-style top chrome
        let header = div()
            .w_full()
            .bg(c::surface())
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .pt(px(top_pad))
                    .pb(px(9.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("hdr-sess-chip")
                            .flex_1()
                            .min_w_0()
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(9.))
                            .bg(c::editor_dark())
                            .border_1()
                            .border_color(if self.session_sheet_open {
                                c::accent()
                            } else {
                                c::border()
                            })
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.connected {
                                    bridge::haptic_tap();
                                    this.session_sheet_open = !this.session_sheet_open;
                                    if this.session_sheet_open {
                                        this.fetch_sessions();
                                        this.fetch_projects();
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .size(px(18.))
                                    .rounded(px(5.))
                                    .flex_none()
                                    .bg(c::accent())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c::contrast_fg(c::accent()))
                                    .child("V"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c::text())
                                    .child(active_title),
                            )
                            .when(self.connected, |row| {
                                row.child(ui::icon_chevron(
                                    self.session_sheet_open,
                                    c::text_subtle(),
                                ))
                            }),
                    )
                    .child(ui::hud_badge(
                        "hdr-status-b",
                        status_label,
                        status_color,
                        status_live,
                    ))
                    .when(self.connected, |row| {
                        row.child(
                            div()
                                .id("hdr-settings-btn")
                                .size(px(30.))
                                .flex_none()
                                .rounded(px(8.))
                                .bg(c::element())
                                .border_1()
                                .border_color(c::border_strong())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(14.))
                                .text_color(c::text_muted())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    bridge::haptic_tap();
                                    this.blur_keyboard(cx);
                                    this.session_sheet_open = false;
                                    this.tab = MobileTab::More;
                                    this.more_sub = MoreSubTab::Settings;
                                    cx.notify();
                                }))
                                .child(ui::icon_settings(c::text_muted())),
                        )
                    }),
            )
            .child(motion::busy_line("hdr-busy-line", any_live, status_color))
            .child(div().w_full().h(px(1.)).bg(c::border()));

        let body: AnyElement = if !self.connected {
            self.render_pair_screen(cx)
        } else {
            match self.tab {
                MobileTab::Home => self.render_home_tab(cx),
                MobileTab::Chat => self.render_chat_tab(kb_h, cx),
                MobileTab::Beads => self.render_beads_tab(cx),
                MobileTab::Code => self.render_code_tab(cx),
                MobileTab::More => self.render_more_tab(cx),
            }
        };

        let nav_btn = |id: &'static str,
                       label: &'static str,
                       target: MobileTab,
                       has_alert: bool|
         -> Stateful<gpui::Div> {
            let active = self.tab == target;
            let fg = if active { c::accent() } else { c::text_muted() };
            let icon_el: AnyElement = match target {
                MobileTab::Home => div()
                    .h(px(14.))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(fg)
                    .child("◆")
                    .into_any_element(),
                MobileTab::Chat => div()
                    .h(px(14.))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(fg)
                    .child("◉")
                    .into_any_element(),
                MobileTab::Beads => ui::icon_beads(fg).into_any_element(),
                MobileTab::Code => ui::icon_code(fg).into_any_element(),
                MobileTab::More => div()
                    .h(px(14.))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(fg)
                    .child("⋯")
                    .into_any_element(),
            };
            div()
                .id(id)
                .flex_1()
                .py(px(7.))
                .rounded(px(11.))
                .bg(if active {
                    c::element_selected()
                } else {
                    c::surface()
                })
                .border_1()
                .border_color(if active {
                    c::accent().opacity(0.65)
                } else {
                    c::surface()
                })
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(2.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    bridge::haptic_tap();
                    this.blur_keyboard(cx);
                    this.session_sheet_open = false;
                    this.tab = target;
                    match target {
                        MobileTab::Home => {
                            this.fetch_beads();
                            this.fetch_sessions();
                        }
                        MobileTab::Chat => {
                            if let Some(sid) = this.active_session_id.clone() {
                                this.fetch_replay(sid);
                            }
                        }
                        MobileTab::Beads => this.fetch_beads(),
                        MobileTab::Code => match this.code_sub {
                            CodeSubTab::Git => this.fetch_git_state(),
                            CodeSubTab::Terminal => this.fetch_terminal(),
                            CodeSubTab::Problems => this.fetch_diagnostics(),
                        },
                        MobileTab::More => match this.more_sub {
                            MoreSubTab::Routines => this.fetch_routines(),
                            MoreSubTab::Market => {
                                this.fetch_market();
                                this.fetch_self_improve();
                            }
                            MoreSubTab::Settings => {}
                        },
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .child(icon_el)
                        .when(has_alert, |r| {
                            r.child(div().size(px(5.)).rounded_full().bg(c::yellow()))
                        }),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .font_weight(if active {
                            FontWeight::BOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(fg)
                        .child(label),
                )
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
                    .bg(if *is_err {
                        c::red_tint()
                    } else {
                        c::element_selected()
                    })
                    .border_b_1()
                    .border_color(if *is_err { c::red() } else { c::accent() })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .text_color(if *is_err { c::red() } else { c::accent() })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toast = None;
                        cx.notify();
                    }))
                    .child(div().flex_1().min_w_0().child(msg.clone()))
                    .child("×"),
            );
        }

        if let Some(lbl) = &self.busy_label {
            root = root.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(4.))
                    .bg(c::editor_dark())
                    .font_family(MONO)
                    .text_size(px(10.))
                    .text_color(c::text_subtle())
                    .child(lbl.clone()),
            );
        }

        if self.connected && self.session_sheet_open {
            root = root.child(self.render_session_sheet(cx));
        }

        root = root.child(body);

        // Floating 5-Tab Bottom Navigation Dock
        if self.connected && kb_h < 40.0 {
            let beads_alert = tel.unread_mail > 0 || tel.convoy_running;
            root = root.child(
                div()
                    .w_full()
                    .px(px(10.))
                    .pt(px(6.))
                    .pb(px(bottom_pad))
                    .bg(c::bg())
                    .child(
                        div()
                            .w_full()
                            .p(px(4.))
                            .rounded(px(14.))
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border_strong())
                            .flex()
                            .gap(px(4.))
                            .child(nav_btn("nav-home", "Home", MobileTab::Home, false))
                            .child(nav_btn(
                                "nav-chat",
                                "Chat",
                                MobileTab::Chat,
                                self.replay.running,
                            ))
                            .child(nav_btn("nav-beads", "Beads", MobileTab::Beads, beads_alert))
                            .child(nav_btn(
                                "nav-code",
                                "Code",
                                MobileTab::Code,
                                !self.diagnostics.is_empty(),
                            ))
                            .child(nav_btn("nav-more", "More", MobileTab::More, false)),
                    ),
            );
        } else {
            root = root.child(div().w_full().h(px(bottom_pad)).bg(c::bg()));
        }

        root
    }
}
