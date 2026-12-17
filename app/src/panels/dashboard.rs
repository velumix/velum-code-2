//! Native GPUI Home Dashboard (`ViewKind::Dashboard`): gamified Velum Beads
//! Progression & Triad Command Deck powered by Velum's DX11/12 HLSL HUD shader
//! kit (`crate::hud`), bespoke embedded rank/Triad emblems (`VelumAssets`),
//! analytical motion tweens (`crate::motion`), and live `.beads/` telemetry.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration as StdDuration;

use chrono::{Datelike as _, Duration, NaiveDate, Utc};
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{h_flex, v_flex, Icon, IconName, StyledExt as _};
use serde_json::Value;

mod dispatch;
use super::folder_name;
use crate::backend;
use crate::hud::{
    hud_badge, hud_gauge_animated, hud_gauge_bar_animated, hud_ring_dial_animated, HudButton,
    HudChamfer as _, HudMaterial, HudPanel,
};
use crate::motion;
use crate::status_monitor::{format_elapsed_live, ModelPhase};
use crate::ui::UiStyled as _;
use crate::workspace::beads::format_elapsed_rfc3339;
use crate::workspace::{dot, pulse_dot};
use crate::{palette as c, SettingsCategory, ViewKind, Workspace, MONO};

// ─────────────────────────────────────────────────────────────────────────────
// 1. Gamified Velum Beads Progression Engine (Pure & Unit-Tested)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RankTier {
    Initiate = 0,
    Beadsmith = 1,
    Vanguard = 2,
    Architect = 3,
    TriadWarden = 4,
    BeadSovereign = 5,
}

impl RankTier {
    pub(crate) const ALL: [Self; 6] = [
        Self::Initiate,
        Self::Beadsmith,
        Self::Vanguard,
        Self::Architect,
        Self::TriadWarden,
        Self::BeadSovereign,
    ];

    pub(crate) const fn roman(self) -> &'static str {
        match self {
            Self::Initiate => "TIER I",
            Self::Beadsmith => "TIER II",
            Self::Vanguard => "TIER III",
            Self::Architect => "TIER IV",
            Self::TriadWarden => "TIER V",
            Self::BeadSovereign => "TIER VI",
        }
    }

    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Initiate => "Initiate",
            Self::Beadsmith => "Beadsmith",
            Self::Vanguard => "Vanguard",
            Self::Architect => "Architect",
            Self::TriadWarden => "Triad Warden",
            Self::BeadSovereign => "Bead Sovereign",
        }
    }

    pub(crate) const fn emblem_asset(self) -> &'static str {
        match self {
            Self::Initiate => "velum/dashboard/rank_initiate.png",
            Self::Beadsmith => "velum/dashboard/rank_smith.png",
            Self::Vanguard => "velum/dashboard/rank_vanguard.png",
            Self::Architect => "velum/dashboard/rank_architect.png",
            Self::TriadWarden => "velum/dashboard/rank_warden.png",
            Self::BeadSovereign => "velum/dashboard/rank_sovereign.png",
        }
    }

    pub(crate) const fn min_xp(self) -> u64 {
        match self {
            Self::Initiate => 0,
            Self::Beadsmith => 600,
            Self::Vanguard => 1_800,
            Self::Architect => 3_600,
            Self::TriadWarden => 6_400,
            Self::BeadSovereign => 10_500,
        }
    }

    pub(crate) const fn next(self) -> Option<Self> {
        match self {
            Self::Initiate => Some(Self::Beadsmith),
            Self::Beadsmith => Some(Self::Vanguard),
            Self::Vanguard => Some(Self::Architect),
            Self::Architect => Some(Self::TriadWarden),
            Self::TriadWarden => Some(Self::BeadSovereign),
            Self::BeadSovereign => None,
        }
    }

    pub(crate) const fn base_level(self) -> u32 {
        match self {
            Self::Initiate => 1,
            Self::Beadsmith => 4,
            Self::Vanguard => 7,
            Self::Architect => 10,
            Self::TriadWarden => 14,
            Self::BeadSovereign => 18,
        }
    }

    pub(crate) const fn levels_in_tier(self) -> u32 {
        match self {
            Self::Initiate | Self::Beadsmith | Self::Vanguard => 3,
            Self::Architect | Self::TriadWarden => 4,
            Self::BeadSovereign => 1,
        }
    }

    pub(crate) fn accent(self) -> Hsla {
        match self {
            Self::Initiate => c::text_muted(),
            Self::Beadsmith => c::green(),
            Self::Vanguard => c::accent(),
            Self::Architect => c::purple(),
            Self::TriadWarden => c::yellow(),
            Self::BeadSovereign => c::accent(),
        }
    }

    pub(crate) fn from_xp(xp: u64) -> Self {
        for &tier in Self::ALL.iter().rev() {
            if xp >= tier.min_xp() {
                return tier;
            }
        }
        Self::Initiate
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TriadSeatKind {
    Orchestrator,
    Workhorse,
    Specialist,
}

impl TriadSeatKind {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Orchestrator => "Orchestrator",
            Self::Workhorse => "Workhorse",
            Self::Specialist => "Specialist",
        }
    }

    pub(crate) const fn callsign(self) -> &'static str {
        match self {
            Self::Orchestrator => "MAYOR",
            Self::Workhorse => "POLECAT",
            Self::Specialist => "ARCHITECT",
        }
    }

    pub(crate) const fn sigil_asset(self) -> &'static str {
        match self {
            Self::Orchestrator => "velum/dashboard/triad_orchestrator.png",
            Self::Workhorse => "velum/dashboard/triad_workhorse.png",
            Self::Specialist => "velum/dashboard/triad_specialist.png",
        }
    }

    pub(crate) fn accent(self) -> Hsla {
        match self {
            Self::Orchestrator => c::purple(),
            Self::Workhorse => c::accent(),
            Self::Specialist => c::yellow(),
        }
    }
}

#[derive(Clone, Debug)]
struct TriadLiveActivity {
    source: &'static str,
    bead_id: String,
    phase: String,
    active_tool: Option<String>,
    elapsed: Option<String>,
    last_line: Option<String>,
    is_silent: bool,
}

#[derive(Clone, Debug)]
struct TriadSeatTelemetry {
    seat: TriadSeatKind,
    provider: String,
    closed_count: u64,
    active_count: u64,
    xp_contributed: u64,
    share_ratio: f32,
    pinned_bead: Option<(String, String)>,
    live_activity: Option<TriadLiveActivity>,
}

#[derive(Clone, Debug)]
struct QuestLiveExec {
    phase: String,
    active_tool: Option<String>,
    elapsed: Option<String>,
    is_silent: bool,
}

#[derive(Clone, Debug)]
struct QuestCardItem {
    id: String,
    title: String,
    kind: String,
    status: String,
    priority: u8,
    assignee: Option<String>,
    routed_provider: String,
    routed_seat: TriadSeatKind,
    base_xp: u64,
    boosted_xp: u64,
    is_hooked: bool,
}

#[derive(Clone, Debug)]
struct ConvoyCardItem {
    id: String,
    title: String,
    kind: String,
    done: u64,
    total: u64,
    bounty_xp: u64,
}

#[derive(Clone, Debug)]
struct ComboPerk {
    label: String,
    bonus_str: String,
    active: bool,
}

#[derive(Clone, Debug)]
struct AchievementBadge {
    id: &'static str,
    title: &'static str,
    hint: &'static str,
    unlocked: bool,
}

#[derive(Clone, Debug)]
struct DayActivityPip {
    short_day: &'static str,
    completions: u32,
    is_today: bool,
}

#[derive(Clone, Debug)]
struct BeadsProgression {
    initialized: bool,
    total_xp: u64,
    bead_xp: u64,
    memory_xp: u64,
    compliance_xp: u64,
    tier: RankTier,
    level: u32,
    tier_progress_ratio: f32,
    xp_to_next_tier: u64,
    next_tier_title: Option<&'static str>,
    current_streak_days: u32,
    best_streak_days: u32,
    week_pips: Vec<DayActivityPip>,
    combo_multiplier: f32,
    combo_perks: Vec<ComboPerk>,
    triad_seats: [TriadSeatTelemetry; 3],
    active_quests: Vec<QuestCardItem>,
    convoys: Vec<ConvoyCardItem>,
    achievements: Vec<AchievementBadge>,
    total_beads: u64,
    closed_beads: u64,
    in_progress_beads: u64,
    ready_beads: u64,
    memories_count: u64,
    completion_ratio: f32,
    compliance_ratio: f32,
}

/// Deterministic base XP value for a single bead (used for both earned XP on
/// closed beads and bounty previews on open/in-progress quests).
pub(crate) fn bead_xp_value(
    kind: &str,
    priority: u8,
    has_summary: bool,
    is_specialist_craft: bool,
) -> u64 {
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
    let craft = if has_summary { 25 } else { 0 } + if is_specialist_craft { 35 } else { 0 };
    base + prio + craft
}

fn parse_utc_date(ts: &str) -> Option<NaiveDate> {
    let head = ts.trim().get(0..10)?;
    NaiveDate::parse_from_str(head, "%Y-%m-%d").ok()
}

fn normalize_agent_base(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let head = lower.split(':').next().unwrap_or(&lower);
    let head = head
        .rsplit_once("-w")
        .filter(|(_, n)| n.parse::<usize>().is_ok())
        .map_or(head, |(provider, _)| provider);
    if head == "agy" {
        "antigravity".to_owned()
    } else {
        head.to_owned()
    }
}

fn seat_for_provider(agent: &str, cfg: &backend::BeadsTriadConfig) -> TriadSeatKind {
    let base = normalize_agent_base(agent);
    if base == normalize_agent_base(&cfg.orchestrator_provider) {
        TriadSeatKind::Orchestrator
    } else if base == normalize_agent_base(&cfg.specialist_provider) {
        TriadSeatKind::Specialist
    } else {
        TriadSeatKind::Workhorse
    }
}

fn is_specialist_bead(labels: &[String], priority: u8, cfg: &backend::BeadsTriadConfig) -> bool {
    if priority <= cfg.specialist_max_priority {
        return true;
    }
    labels.iter().any(|lbl| {
        let low = lbl.trim().to_ascii_lowercase();
        cfg.specialist_labels
            .iter()
            .any(|spec| spec.eq_ignore_ascii_case(&low))
    })
}

fn route_bead_seat(
    assignee: Option<&str>,
    kind: &str,
    labels: &[String],
    priority: u8,
    cfg: &backend::BeadsTriadConfig,
) -> (TriadSeatKind, String) {
    if let Some(a) = assignee.filter(|s| !s.trim().is_empty()) {
        let seat = seat_for_provider(a, cfg);
        let provider = match seat {
            TriadSeatKind::Orchestrator => cfg.orchestrator_provider.clone(),
            TriadSeatKind::Workhorse => cfg.workhorse_provider.clone(),
            TriadSeatKind::Specialist => cfg.specialist_provider.clone(),
        };
        return (seat, provider);
    }
    if matches!(kind, "epic" | "convoy" | "molecule") {
        return (
            TriadSeatKind::Orchestrator,
            cfg.orchestrator_provider.clone(),
        );
    }
    if is_specialist_bead(labels, priority, cfg) {
        return (TriadSeatKind::Specialist, cfg.specialist_provider.clone());
    }
    (TriadSeatKind::Workhorse, cfg.workhorse_provider.clone())
}

fn compute_streaks(active_days: &BTreeSet<NaiveDate>, today: NaiveDate) -> (u32, u32) {
    if active_days.is_empty() {
        return (0, 0);
    }
    // Best consecutive run across all recorded dates.
    let mut best = 0u32;
    let mut run = 0u32;
    let mut prev: Option<NaiveDate> = None;
    for &d in active_days {
        if prev.is_some_and(|p| d == p + Duration::days(1)) {
            run += 1;
        } else {
            run = 1;
        }
        best = best.max(run);
        prev = Some(d);
    }

    // Current streak: anchor at the latest active day if it is today, yesterday,
    // or tomorrow (tolerating local vs UTC calendar rollover).
    let anchor = if active_days.contains(&(today + Duration::days(1))) {
        Some(today + Duration::days(1))
    } else if active_days.contains(&today) {
        Some(today)
    } else if active_days.contains(&(today - Duration::days(1))) {
        Some(today - Duration::days(1))
    } else {
        None
    };

    let mut current = 0u32;
    if let Some(mut cursor) = anchor {
        while active_days.contains(&cursor) {
            current += 1;
            cursor -= Duration::days(1);
        }
    }
    (current, best)
}

fn weekday_short(d: NaiveDate) -> &'static str {
    match d.weekday() {
        chrono::Weekday::Mon => "M",
        chrono::Weekday::Tue => "T",
        chrono::Weekday::Wed => "W",
        chrono::Weekday::Thu => "T",
        chrono::Weekday::Fri => "F",
        chrono::Weekday::Sat => "S",
        chrono::Weekday::Sun => "S",
    }
}

fn clip_single_line(raw: &str, max_chars: usize) -> Option<String> {
    let line = raw
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    let mut chars = line.chars();
    let clipped: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        Some(format!("{clipped}…"))
    } else {
        Some(clipped)
    }
}

fn apply_live_chat_to_triad(
    seats: &mut [TriadSeatTelemetry; 3],
    threads: &[crate::sample::Thread],
    cfg: &backend::BeadsTriadConfig,
) {
    for t in threads {
        if !t.running {
            continue;
        }
        let Some(bead_id) = t
            .active_bead_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let seat_idx = seat_for_provider(t.provider.command(), cfg) as usize;
        if seats[seat_idx].live_activity.is_some() {
            continue;
        }
        let active_tool = t.monitor.active_tools.first().map(|tool| tool.name.clone());
        let last_line = t
            .monitor
            .detail_text
            .as_deref()
            .and_then(|s| clip_single_line(s, 76))
            .or_else(|| clip_single_line(&t.monitor.status_text, 76));
        let waiting_user = matches!(
            t.monitor.phase,
            ModelPhase::WaitingApproval | ModelPhase::WaitingQuestion | ModelPhase::Retrying
        );
        let is_silent = !waiting_user && t.monitor.quiet_seconds().is_some_and(|q| q >= 25);
        seats[seat_idx].live_activity = Some(TriadLiveActivity {
            source: "Chat",
            bead_id: bead_id.to_owned(),
            phase: t.monitor.phase.short_label().to_owned(),
            active_tool,
            elapsed: Some(format_elapsed_live(t.monitor.elapsed())),
            last_line,
            is_silent,
        });
        if seats[seat_idx].active_count == 0 {
            seats[seat_idx].active_count = 1;
        }
    }
}

fn format_xp(xp: u64) -> String {
    let s = xp.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn compute_beads_progression(
    snap: Option<&Value>,
    policy: &backend::BeadsPolicySnapshot,
    convoy_run: Option<&backend::ConvoyRunView>,
    forge_ready_with_pass: bool,
    today: NaiveDate,
) -> BeadsProgression {
    let cfg = &policy.config;
    let initialized = snap
        .and_then(|s| s["prime"]["initialized"].as_bool())
        .unwrap_or(false);

    let beads_arr = snap
        .and_then(|s| s["beads"].as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let ready_arr = snap
        .and_then(|s| s["ready"].as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let hooks_arr = snap
        .and_then(|s| s["hooks"].as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let memories_arr = snap
        .and_then(|s| s["memories"].as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Index bead titles by ID for hook display.
    let mut title_by_id: HashMap<String, String> = HashMap::new();
    for b in beads_arr {
        if let Some(id) = b["id"].as_str() {
            let title = b["title"].as_str().unwrap_or(id);
            title_by_id.insert(id.to_owned(), title.to_owned());
        }
    }

    let mut hooked_ids: BTreeSet<String> = BTreeSet::new();
    let mut seat_hooks: [Option<(String, String)>; 3] = [None, None, None];
    for h in hooks_arr {
        let Some(agent) = h["agent"].as_str() else {
            continue;
        };
        let Some(bead_id) = h["bead_id"].as_str() else {
            continue;
        };
        hooked_ids.insert(bead_id.to_owned());
        let seat_idx = seat_for_provider(agent, cfg) as usize;
        if seat_hooks[seat_idx].is_none() {
            let title = title_by_id
                .get(bead_id)
                .cloned()
                .unwrap_or_else(|| bead_id.to_owned());
            seat_hooks[seat_idx] = Some((bead_id.to_owned(), title));
        }
    }

    // Aggregate XP, daily activity, per-Triad seat contributions, and milestone flags.
    let mut bead_xp = 0u64;
    let mut seat_closed = [0u64; 3];
    let mut seat_active = [0u64; 3];
    let mut seat_xp = [0u64; 3];
    let mut active_days: BTreeSet<NaiveDate> = BTreeSet::new();
    let mut daily_closes: BTreeMap<NaiveDate, u32> = BTreeMap::new();
    let mut closed_epic_or_mol = false;
    let mut closed_count_live = 0u64;
    let mut in_progress_count_live = 0u64;

    for b in beads_arr {
        let status = b["status"].as_str().unwrap_or("open");
        let kind = b["kind"].as_str().unwrap_or("task");
        let priority = b["priority"].as_u64().unwrap_or(2).min(4) as u8;
        let assignee = b["assignee"].as_str();
        let labels: Vec<String> = b["labels"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        // A conversation or its automatic wrapper is not a finished quest.
        if status == "closed"
            && labels.iter().any(|l| {
                l == "convoy-message"
                    || l == "convoy-peer"
                    || (kind == "convoy" && l == "dashboard")
            })
        {
            continue;
        }
        let has_summary = b["close_summary"]
            .as_str()
            .is_some_and(|s| s.trim().len() >= 24);
        let specialist_craft = is_specialist_bead(&labels, priority, cfg);
        let (seat, _) = route_bead_seat(assignee, kind, &labels, priority, cfg);
        let seat_idx = seat as usize;

        match status {
            "closed" => {
                closed_count_live += 1;
                let xp = bead_xp_value(kind, priority, has_summary, specialist_craft);
                bead_xp += xp;
                seat_closed[seat_idx] += 1;
                seat_xp[seat_idx] += xp;
                if matches!(kind, "epic" | "convoy" | "molecule") {
                    closed_epic_or_mol = true;
                }
                if let Some(d) = b["closed_at"]
                    .as_str()
                    .and_then(parse_utc_date)
                    .or_else(|| b["updated_at"].as_str().and_then(parse_utc_date))
                {
                    active_days.insert(d);
                    *daily_closes.entry(d).or_insert(0) += 1;
                }
            }
            "in_progress" => {
                in_progress_count_live += 1;
                seat_active[seat_idx] += 1;
            }
            _ => {}
        }
    }

    for mem in memories_arr {
        if let Some(d) = mem["updated_at"].as_str().and_then(parse_utc_date) {
            active_days.insert(d);
        }
    }

    let memories_count = memories_arr.len() as u64;
    let memory_xp = memories_count * 40;
    let compliance_xp = policy.stats.compliant_turns * 15;
    let total_xp = bead_xp + memory_xp + compliance_xp;

    let tier = RankTier::from_xp(total_xp);
    let (level, tier_progress_ratio, xp_to_next_tier, next_tier_title) = match tier.next() {
        Some(next_tier) => {
            let span = (next_tier.min_xp() - tier.min_xp()).max(1);
            let into = total_xp.saturating_sub(tier.min_xp());
            let ratio = (into as f32 / span as f32).clamp(0.0, 1.0);
            let sub_lvl = ((ratio * tier.levels_in_tier() as f32).floor() as u32)
                .min(tier.levels_in_tier().saturating_sub(1));
            (
                tier.base_level() + sub_lvl,
                ratio,
                next_tier.min_xp().saturating_sub(total_xp),
                Some(next_tier.title()),
            )
        }
        None => {
            let overflow = total_xp.saturating_sub(tier.min_xp());
            let prestige_step = 2_500u64;
            let extra = (overflow / prestige_step) as u32;
            let rem = overflow % prestige_step;
            (
                tier.base_level() + extra,
                (rem as f32 / prestige_step as f32).clamp(0.0, 1.0),
                prestige_step.saturating_sub(rem),
                Some("Prestige +1"),
            )
        }
    };

    let (current_streak_days, best_streak_days) = compute_streaks(&active_days, today);

    // 7-day rolling activity pips ending at max(today, latest active day within +1d).
    let end_day = if active_days.contains(&(today + Duration::days(1))) {
        today + Duration::days(1)
    } else {
        today
    };
    let week_pips: Vec<DayActivityPip> = (0..7)
        .rev()
        .map(|offset| {
            let d = end_day - Duration::days(offset);
            DayActivityPip {
                short_day: weekday_short(d),
                completions: *daily_closes.get(&d).unwrap_or(&0),
                is_today: offset == 0,
            }
        })
        .collect();

    // Compliance ratio & Combo bonuses.
    let total_turns = policy.stats.compliant_turns + policy.stats.off_bead_violations;
    let compliance_ratio = if total_turns == 0 {
        if cfg.enforcement.is_mandatory() {
            1.0
        } else {
            0.0
        }
    } else {
        (policy.stats.compliant_turns as f32 / total_turns as f32).clamp(0.0, 1.0)
    };

    let streak_bonus = match current_streak_days {
        0..=1 => 0.0_f32,
        2 => 0.15,
        3..=4 => 0.30,
        5..=6 => 0.50,
        _ => 0.75,
    };
    let triad_roles_contributed = seat_closed.iter().filter(|&&n| n > 0).count();
    let triad_bonus = match triad_roles_contributed {
        3 => 0.40_f32,
        2 => 0.20,
        _ => 0.0,
    };
    let clean_discipline = cfg.enforcement.is_mandatory()
        && (policy.stats.off_bead_violations == 0 || compliance_ratio >= 0.95);
    let discipline_bonus = if clean_discipline { 0.25_f32 } else { 0.0 };

    let combo_multiplier = 1.0 + streak_bonus + triad_bonus + discipline_bonus;

    let combo_perks = vec![
        ComboPerk {
            label: if current_streak_days >= 2 {
                format!("{current_streak_days}d Streak")
            } else {
                "2d Streak".into()
            },
            bonus_str: if streak_bonus > 0.0 {
                format!("+{:.2}x", streak_bonus)
            } else {
                "+0.15x".into()
            },
            active: streak_bonus > 0.0,
        },
        ComboPerk {
            label: if triad_roles_contributed == 3 {
                "Triad Resonance".into()
            } else {
                "Triad Sync".into()
            },
            bonus_str: if triad_bonus > 0.0 {
                format!("+{:.2}x", triad_bonus)
            } else {
                "+0.20x".into()
            },
            active: triad_bonus > 0.0,
        },
        ComboPerk {
            label: "Zero-Drift".into(),
            bonus_str: "+0.25x".into(),
            active: clean_discipline,
        },
    ];

    // Live convoy worker activity per Triad seat.
    let mut seat_live_activity: [Option<TriadLiveActivity>; 3] = [None, None, None];
    if let Some(run) = convoy_run {
        for w in &run.workers {
            if matches!(w.status.as_str(), "running" | "spawning") {
                let seat = match w.role.to_ascii_lowercase().as_str() {
                    "orchestrator" => TriadSeatKind::Orchestrator,
                    "specialist" => TriadSeatKind::Specialist,
                    "workhorse" => TriadSeatKind::Workhorse,
                    _ => seat_for_provider(&w.provider, cfg),
                };
                let phase = if !w.phase.trim().is_empty() {
                    w.phase.trim().to_owned()
                } else {
                    w.status.clone()
                };
                let active_tool = w
                    .active_tool
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let is_silent = w.is_silent || phase == "silent_warn";
                seat_live_activity[seat as usize] = Some(TriadLiveActivity {
                    source: "Convoy",
                    bead_id: w.bead_id.clone(),
                    phase,
                    active_tool,
                    elapsed: format_elapsed_rfc3339(&w.started_at),
                    last_line: clip_single_line(&w.last_line, 76),
                    is_silent,
                });
            }
        }
    }

    let closed_denom = closed_count_live.max(1) as f32;
    let triad_seats = [
        TriadSeatTelemetry {
            seat: TriadSeatKind::Orchestrator,
            provider: cfg.orchestrator_provider.clone(),
            closed_count: seat_closed[0],
            active_count: seat_active[0],
            xp_contributed: seat_xp[0],
            share_ratio: (seat_closed[0] as f32 / closed_denom).clamp(0.0, 1.0),
            pinned_bead: seat_hooks[0].clone(),
            live_activity: seat_live_activity[0].clone(),
        },
        TriadSeatTelemetry {
            seat: TriadSeatKind::Workhorse,
            provider: cfg.workhorse_provider.clone(),
            closed_count: seat_closed[1],
            active_count: seat_active[1],
            xp_contributed: seat_xp[1],
            share_ratio: (seat_closed[1] as f32 / closed_denom).clamp(0.0, 1.0),
            pinned_bead: seat_hooks[1].clone(),
            live_activity: seat_live_activity[1].clone(),
        },
        TriadSeatTelemetry {
            seat: TriadSeatKind::Specialist,
            provider: cfg.specialist_provider.clone(),
            closed_count: seat_closed[2],
            active_count: seat_active[2],
            xp_contributed: seat_xp[2],
            share_ratio: (seat_closed[2] as f32 / closed_denom).clamp(0.0, 1.0),
            pinned_bead: seat_hooks[2].clone(),
            live_activity: seat_live_activity[2].clone(),
        },
    ];

    // Active & Ready Quests (deduplicated, hooks & in_progress first, then ready by priority).
    let mut seen_quests: BTreeSet<String> = BTreeSet::new();
    let mut active_quests: Vec<QuestCardItem> = Vec::new();
    let push_quest = |b: &Value, seen: &mut BTreeSet<String>, out: &mut Vec<QuestCardItem>| {
        let Some(id) = b["id"].as_str() else {
            return;
        };
        if !seen.insert(id.to_owned()) {
            return;
        }
        let status = b["status"].as_str().unwrap_or("open");
        if status == "closed" {
            return;
        }
        let kind = b["kind"].as_str().unwrap_or("task");
        let title = b["title"].as_str().unwrap_or(id);
        let priority = b["priority"].as_u64().unwrap_or(2).min(4) as u8;
        let assignee = b["assignee"].as_str();
        let labels: Vec<String> = b["labels"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let specialist_craft = is_specialist_bead(&labels, priority, cfg);
        let (routed_seat, routed_provider) =
            route_bead_seat(assignee, kind, &labels, priority, cfg);
        // Estimate bounty including the +25 summary craft bonus.
        let base_xp = bead_xp_value(kind, priority, true, specialist_craft);
        let boosted_xp = (base_xp as f32 * combo_multiplier).round() as u64;
        out.push(QuestCardItem {
            id: id.to_owned(),
            title: title.to_owned(),
            kind: kind.to_owned(),
            status: status.to_owned(),
            priority,
            assignee: assignee.map(str::to_owned),
            routed_provider,
            routed_seat,
            base_xp,
            boosted_xp,
            is_hooked: hooked_ids.contains(id),
        });
    };

    for b in beads_arr {
        if b["status"].as_str() == Some("in_progress") {
            push_quest(b, &mut seen_quests, &mut active_quests);
        }
    }
    for b in ready_arr {
        push_quest(b, &mut seen_quests, &mut active_quests);
    }
    active_quests.sort_by(|a, b| {
        b.is_hooked
            .cmp(&a.is_hooked)
            .then_with(|| (b.status == "in_progress").cmp(&(a.status == "in_progress")))
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| a.id.cmp(&b.id))
    });
    active_quests.truncate(4);

    // Convoys / Epics / Molecules rollup from `prime.convoys`.
    let mut convoys: Vec<ConvoyCardItem> = snap
        .and_then(|s| s["prime"]["convoys"].as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|cv| {
                    let id = cv["id"].as_str()?.to_owned();
                    let title = cv["title"].as_str().unwrap_or(&id).to_owned();
                    let kind = cv["kind"].as_str().unwrap_or("epic").to_owned();
                    let done = cv["done"].as_u64().unwrap_or(0);
                    let total = cv["total"].as_u64().unwrap_or(0);
                    let base = bead_xp_value(&kind, 1, true, true);
                    let bounty_xp = (base as f32 * combo_multiplier).round() as u64;
                    Some(ConvoyCardItem {
                        id,
                        title,
                        kind,
                        done,
                        total,
                        bounty_xp,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    convoys.truncate(3);

    // Achievements ribbon.
    let achievements = vec![
        AchievementBadge {
            id: "ach-first",
            title: "First Blood",
            hint: "Close 1+ bead",
            unlocked: closed_count_live >= 1,
        },
        AchievementBadge {
            id: "ach-triad",
            title: "Triad Sync",
            hint: "All 3 Triad roles ship",
            unlocked: triad_roles_contributed == 3,
        },
        AchievementBadge {
            id: "ach-lore",
            title: "Lorekeeper",
            hint: "10+ memory facts",
            unlocked: memories_count >= 10,
        },
        AchievementBadge {
            id: "ach-drift",
            title: "Zero Drift",
            hint: "Mandatory ON, 0 violations",
            unlocked: clean_discipline,
        },
        AchievementBadge {
            id: "ach-convoy",
            title: "Commander",
            hint: "Complete an epic/molecule",
            unlocked: closed_epic_or_mol,
        },
        AchievementBadge {
            id: "ach-forge",
            title: "Forge Ready",
            hint: "Forge online w/ QA pass",
            unlocked: forge_ready_with_pass,
        },
    ];

    let count_from_prime = |key: &str, fallback: u64| {
        snap.and_then(|s| s["prime"]["counts"][key].as_u64())
            .unwrap_or(fallback)
    };
    let total_beads = count_from_prime("total", beads_arr.len() as u64);
    let closed_beads = count_from_prime("closed", closed_count_live);
    let in_progress_beads = count_from_prime("in_progress", in_progress_count_live);
    let ready_beads = count_from_prime("ready", ready_arr.len() as u64);
    let completion_ratio = if total_beads > 0 {
        (closed_beads as f32 / total_beads as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };

    BeadsProgression {
        initialized,
        total_xp,
        bead_xp,
        memory_xp,
        compliance_xp,
        tier,
        level,
        tier_progress_ratio,
        xp_to_next_tier,
        next_tier_title,
        current_streak_days,
        best_streak_days,
        week_pips,
        combo_multiplier,
        combo_perks,
        triad_seats,
        active_quests,
        convoys,
        achievements,
        total_beads,
        closed_beads,
        in_progress_beads,
        ready_beads,
        memories_count,
        completion_ratio,
        compliance_ratio,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Reusable Gamified HUD Components
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum DashTarget {
    View(ViewKind),
    ForgeExtension,
    RemoteSettings,
}

impl DashTarget {
    fn open(self, ws: &mut Workspace, cx: &mut Context<Workspace>) {
        match self {
            Self::View(kind) => ws.show_view(kind, cx),
            Self::ForgeExtension => ws.open_forge_extension(cx),
            Self::RemoteSettings => {
                ws.settings_category = SettingsCategory::RemoteAccess;
                ws.show_view(ViewKind::Settings, cx);
                ws.refresh_remote_status(cx);
            }
        }
    }
}

/// Bespoke Rank Emblem PNG nested inside a GPU-tweened DX11/12 radial XP ring
/// with a synchronized spring-settle inner emblem entrance.
fn emblem_ring_dial(
    id: impl Into<ElementId>,
    emblem_id: impl Into<ElementId>,
    diameter: Pixels,
    emblem_size: Pixels,
    ratio: f32,
    asset_path: &'static str,
    accent: Hsla,
) -> AnyElement {
    let surface = c::surface();
    let target = ratio.clamp(0.04, 1.0);
    let inner_size = diameter - px(20.);
    let inner_badge = div()
        .size(inner_size)
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(accent.opacity(0.42))
        .bg(c::editor_dark().opacity(0.92))
        .child(
            img(asset_path)
                .size(emblem_size)
                .object_fit(ObjectFit::Contain),
        )
        .with_animation(
            emblem_id,
            Animation::new(StdDuration::from_millis(420))
                .with_easing(motion::spring_settle(0.78, 11.0)),
            |el, t| {
                el.opacity(motion::clamp01(t * 1.25))
                    .mt(px(motion::lerp(6.0, 0.0, t)))
            },
        );
    v_flex()
        .size(diameter)
        .flex_none()
        .items_center()
        .justify_center()
        .child(inner_badge)
        .with_animation(
            id,
            Animation::new(motion::HERO_SWEEP).with_easing(motion::ease_out_expo),
            move |el, t| {
                let sweep = (target * motion::clamp01(t)).clamp(0.02, 1.0);
                el.bg(HudMaterial::ring_dial(surface, accent, sweep, 0.10))
            },
        )
        .into_any_element()
}

struct MiniRingSpec {
    id: &'static str,
    index: usize,
    title: &'static str,
    sub: String,
    ring_value: String,
    ratio: f32,
    accent: Hsla,
    target: DashTarget,
    gen: u64,
}

fn mini_ring_stat(spec: MiniRingSpec, cx: &mut Context<Workspace>) -> AnyElement {
    let surf = c::surface();
    let accent = spec.accent;
    let target = spec.target;
    let anim_id = (spec.id, spec.gen);
    let enter_id = (
        "dash-ring-tile",
        spec.gen.wrapping_mul(16).wrapping_add(spec.index as u64),
    );
    let tile = h_flex()
        .id(spec.id)
        .flex_1()
        .min_w(px(156.))
        .items_center()
        .gap_2p5()
        .px_3()
        .py_2p5()
        .chamfer_tile()
        .border_1()
        .border_color(c::border().opacity(0.55))
        .bg(HudMaterial::tile(surf, accent, 0.06, 0.0))
        .cursor_pointer()
        .hover(move |s| {
            s.border_color(accent.opacity(0.82))
                .bg(HudMaterial::tile(surf, accent, 0.85, 0.18))
        })
        .on_click(cx.listener(move |this, _, _, cx| target.open(this, cx)))
        .child(hud_ring_dial_animated(
            anim_id,
            px(44.),
            spec.ratio,
            0.14,
            spec.ring_value,
            None,
            accent,
        ))
        .child(
            v_flex()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_meta()
                        .font_semibold()
                        .text_color(c::text())
                        .truncate()
                        .child(spec.title),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .truncate()
                        .child(spec.sub),
                ),
        );
    motion::spring_stagger(enter_id, spec.index, 45, 7.0, tile).into_any_element()
}

fn triad_roster_card(
    seat: &TriadSeatTelemetry,
    gen: u64,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let accent = seat.seat.accent();
    let surf = c::surface();
    let idx = seat.seat as usize;
    let is_live = seat.live_activity.is_some();
    let is_silent = seat.live_activity.as_ref().is_some_and(|a| a.is_silent);
    let is_pinned = seat.pinned_bead.is_some();
    let status_badge = if is_live && is_silent {
        hud_badge(
            SharedString::from(format!("dash-triad-silent-{idx}")),
            "SILENT",
            c::yellow(),
            false,
        )
    } else if is_live {
        hud_badge(
            SharedString::from(format!("dash-triad-live-{idx}")),
            "ACTIVE",
            accent,
            true,
        )
    } else if is_pinned {
        hud_badge(
            SharedString::from(format!("dash-triad-pin-{idx}")),
            "HOOKED",
            c::green(),
            false,
        )
    } else {
        hud_badge(
            SharedString::from(format!("dash-triad-idle-{idx}")),
            "STANDBY",
            c::text_muted(),
            false,
        )
    };

    let (hook_line, hook_subline) = if let Some(act) = &seat.live_activity {
        let mut headline = format!("{}: {} · {}", act.source, act.bead_id, act.phase);
        if let Some(tool) = &act.active_tool {
            headline.push_str(&format!(" · {tool}"));
        }
        if let Some(elapsed) = &act.elapsed {
            headline.push_str(&format!(" · {elapsed}"));
        }
        (headline, act.last_line.clone())
    } else if let Some((id, title)) = &seat.pinned_bead {
        (format!("{id} · {title}"), None)
    } else {
        ("No pinned GUPP hook — ready for dispatch".into(), None)
    };

    let hook_indicator: AnyElement = if is_live && is_silent {
        dot(c::yellow()).into_any_element()
    } else if is_live {
        pulse_dot(
            SharedString::from(format!("dash-triad-hook-dot-{idx}")),
            accent,
        )
        .into_any_element()
    } else if is_pinned {
        dot(accent).into_any_element()
    } else {
        dot(c::text_placeholder()).into_any_element()
    };

    let share_pct = (seat.share_ratio * 100.0).round() as u32;
    let enter_id = (
        "dash-triad-in",
        gen.wrapping_mul(8).wrapping_add(idx as u64),
    );
    let rail_id = (
        "dash-triad-rail",
        gen.wrapping_mul(8).wrapping_add(idx as u64),
    );

    let card = v_flex()
        .id(SharedString::from(format!("dash-triad-card-{idx}")))
        .flex_1()
        .min_w(px(220.))
        .p_3()
        .gap_2()
        .chamfer_panel()
        .border_1()
        .border_color(if is_live || is_pinned {
            accent.opacity(0.58)
        } else {
            c::border().opacity(0.58)
        })
        .bg(HudMaterial::panel(surf, accent, 0.44, 0.85))
        .cursor_pointer()
        .hover(move |s| {
            s.border_color(accent.opacity(0.90))
                .bg(HudMaterial::panel(surf, accent, 0.80, 1.1))
        })
        .on_click(cx.listener(|this, _, _, cx| this.show_view(ViewKind::Beads, cx)))
        .child(
            div()
                .w_full()
                .h(px(2.))
                .rounded_full()
                .bg(accent.opacity(0.14))
                .overflow_hidden()
                .child(div().h_full().rounded_full().bg(accent).with_animation(
                    rail_id,
                    Animation::new(StdDuration::from_millis(480)).with_easing(
                        motion::staggered_curve(
                            (idx as f32) * 0.14,
                            motion::ease_out_expo,
                        ),
                    ),
                    move |bar, t| {
                        let target_w = if is_live {
                            1.0
                        } else if is_pinned {
                            0.68
                        } else {
                            0.36
                        };
                        bar.w(relative(target_w * motion::clamp01(t)))
                    },
                )),
        )
        // Header: Custom Triad Sigil + Role + Provider + Live Badge
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .size(px(36.))
                                .flex_none()
                                .rounded(px(8.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .border_1()
                                .border_color(accent.opacity(0.35))
                                .bg(c::editor_dark().opacity(0.85))
                                .child(
                                    img(seat.seat.sigil_asset())
                                        .size(px(28.))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        )
                        .child(
                            v_flex()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(accent)
                                        .child(format!(
                                            "{} · {}",
                                            seat.seat.label(),
                                            seat.seat.callsign()
                                        )),
                                )
                                .child(
                                    div()
                                        .text_label()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .truncate()
                                        .child(seat.provider.to_uppercase()),
                                ),
                        ),
                )
                .child(status_badge),
        )
        // GUPP Hook / Active Mission Strip
        .child(
            v_flex()
                .w_full()
                .gap_0p5()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(if is_live && is_silent {
                    c::yellow().opacity(0.45)
                } else if is_live || is_pinned {
                    accent.opacity(0.32)
                } else {
                    c::border().opacity(0.40)
                })
                .bg(c::editor_dark().opacity(0.75))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_1p5()
                        .child(hook_indicator)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_caption()
                                .text_color(if is_live || is_pinned {
                                    c::text()
                                } else {
                                    c::text_subtle()
                                })
                                .truncate()
                                .child(hook_line),
                        )
                        .when(is_live && is_silent, |row| {
                            row.child(
                                div()
                                    .px_1()
                                    .rounded(px(3.))
                                    .bg(c::yellow().opacity(0.18))
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::yellow())
                                    .flex_none()
                                    .child("SILENT"),
                            )
                        }),
                )
                .when_some(hook_subline, |col, sub| {
                    col.child(
                        div()
                            .w_full()
                            .pl_3()
                            .font_family(MONO)
                            .text_caption()
                            .text_color(c::text_subtle())
                            .truncate()
                            .child(sub),
                    )
                }),
        )
        // Metrics row: Shipped + Active + XP Earned
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .child(format!(
                            "{} shipped · {} active",
                            seat.closed_count, seat.active_count
                        )),
                )
                .child(
                    div()
                        .text_caption()
                        .font_semibold()
                        .font_family(MONO)
                        .text_color(accent)
                        .child(format!("+{} XP", format_xp(seat.xp_contributed))),
                ),
        )
        // Contribution Share Bar
        .child(hud_gauge_animated(
            SharedString::from(format!("dash-triad-gauge-{idx}-{gen}")),
            "Triad Share",
            format!("{share_pct}%"),
            seat.share_ratio,
            14,
            accent,
        ));
    motion::spring_stagger(enter_id, idx, 55, 10.0, card).into_any_element()
}

fn quest_row_card(
    quest: &QuestCardItem,
    index: usize,
    gen: u64,
    live_exec: Option<&QuestLiveExec>,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let accent = quest.routed_seat.accent();
    let surf = c::editor_dark();
    let prio_color = match quest.priority {
        0 => c::red(),
        1 => c::yellow(),
        _ => accent,
    };
    let qid = quest.id.clone();
    let qtitle = quest.title.clone();
    let handoff_qid = quest.id.clone();
    let handoff_from = quest.assignee.clone();
    let is_active = quest.status == "in_progress";
    let is_closed = quest.status == "closed";
    let enter_id = (
        "dash-quest-in",
        gen.wrapping_mul(32).wrapping_add(index as u64),
    );

    let row = h_flex()
        .id(("dash-quest-row", index))
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .py_2()
        .chamfer_tile()
        .border_1()
        .border_color(if quest.is_hooked {
            accent.opacity(0.60)
        } else {
            c::border().opacity(0.50)
        })
        .bg(HudMaterial::tile(
            surf,
            accent,
            if quest.is_hooked { 0.28 } else { 0.04 },
            0.0,
        ))
        .hover(move |s| {
            s.border_color(accent.opacity(0.80))
                .bg(HudMaterial::tile(surf, accent, 0.56, 0.08))
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(prio_color.opacity(0.16))
                                .border_1()
                                .border_color(prio_color.opacity(0.45))
                                .font_family(MONO)
                                .text_caption()
                                .font_semibold()
                                .text_color(prio_color)
                                .flex_none()
                                .child(format!("P{}", quest.priority)),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_caption()
                                .text_color(c::text_subtle())
                                .flex_none()
                                .child(quest.id.clone()),
                        )
                        .child(
                            div()
                                .text_caption()
                                .font_semibold()
                                .text_color(accent)
                                .flex_none()
                                .child(quest.kind.to_uppercase()),
                        )
                        .when(quest.is_hooked, |row| {
                            row.child(
                                div()
                                    .px_1()
                                    .rounded(px(3.))
                                    .bg(c::green().opacity(0.18))
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::green())
                                    .flex_none()
                                    .child("HOOKED"),
                            )
                        })
                        .when_some(live_exec, |row, exec| {
                            let indicator = if exec.is_silent {
                                dot(c::yellow()).into_any_element()
                            } else {
                                pulse_dot(
                                    SharedString::from(format!("dash-quest-live-{index}")),
                                    c::green(),
                                )
                                .into_any_element()
                            };
                            let tint = if exec.is_silent {
                                c::yellow()
                            } else {
                                c::green()
                            };
                            let mut label = exec.phase.clone();
                            if let Some(tool) = &exec.active_tool {
                                label.push_str(&format!(" · {tool}"));
                            }
                            if let Some(elapsed) = &exec.elapsed {
                                label.push_str(&format!(" · {elapsed}"));
                            }
                            row.child(
                                h_flex()
                                    .items_center()
                                    .gap_1()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(tint.opacity(0.14))
                                    .border_1()
                                    .border_color(tint.opacity(0.38))
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(tint)
                                    .flex_none()
                                    .child(indicator)
                                    .child(label),
                            )
                        }),
                )
                .child(
                    div()
                        .text_meta()
                        .font_semibold()
                        .text_color(c::text())
                        .truncate()
                        .child(quest.title.clone()),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .truncate()
                        .child(format!(
                            "Route: {} ({}) · {}",
                            quest.routed_provider,
                            quest.routed_seat.label(),
                            if is_active { "In Progress" } else { "Ready" }
                        )),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .flex_none()
                .child(
                    v_flex()
                        .items_end()
                        .child(
                            div()
                                .font_family(MONO)
                                .text_meta()
                                .font_semibold()
                                .text_color(c::yellow())
                                .child(format!("+{} XP", format_xp(quest.boosted_xp))),
                        )
                        .when(quest.boosted_xp > quest.base_xp, |col| {
                            col.child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(format!("base {}", quest.base_xp)),
                            )
                        }),
                )
                .when(!is_closed, |row| {
                    row.child(
                        HudButton::new(
                            SharedString::from(format!("dash-quest-handoff-{index}")),
                            "Handoff",
                        )
                        .icon(IconName::Replace)
                        .accent(c::purple())
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_beads_handoff(
                                handoff_qid.clone(),
                                handoff_from.clone(),
                                cx,
                            );
                        }))
                        .build(),
                    )
                })
                .child(
                    HudButton::new(
                        SharedString::from(format!("dash-quest-go-{index}")),
                        if is_active { "Inspect" } else { "Work" },
                    )
                    .icon(if is_active {
                        IconName::ArrowRight
                    } else {
                        IconName::Play
                    })
                    .accent(accent)
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if is_active {
                            this.show_view(ViewKind::Beads, cx);
                        } else {
                            this.beads_work_in_chat(qid.clone(), qtitle.clone(), window, cx);
                        }
                    }))
                    .build(),
                ),
        );
    motion::appear_stagger(enter_id, index, 32, 6.0, row).into_any_element()
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Workspace::dashboard_panel
// ─────────────────────────────────────────────────────────────────────────────

impl Workspace {
    pub(crate) fn dashboard_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let workspace_name = folder_name(&self.workspace_path());
        let workspace_path = self.workspace_path();
        let primary = c::accent();
        let gen = self.view_gen;

        // ── Forge telemetry ───────────────────────────────────────────────
        let (forge_ready, forge_known, forge_assets_count, forge_qa_pass) = match &self.forge_report
        {
            Some(rep) => {
                let qa_pass = rep
                    .assets
                    .iter()
                    .filter(|a| a.qa_status.as_deref() == Some("pass"))
                    .count();
                (rep.ready, true, rep.assets.len(), qa_pass)
            }
            None => (false, false, 0, 0),
        };
        let forge_qa_ratio = if forge_assets_count > 0 {
            forge_qa_pass as f32 / forge_assets_count as f32
        } else {
            0.0
        };
        let forge_qa_pct = (forge_qa_ratio * 100.0).round() as u32;

        // ── Gamified Beads Progression Snapshot ───────────────────────────
        let today = Utc::now().date_naive();
        let mut prog = compute_beads_progression(
            self.beads_hub.snapshot.as_ref(),
            &self.beads_hub.policy,
            self.beads_hub.convoy_run.as_ref(),
            forge_ready && forge_qa_pass > 0,
            today,
        );
        apply_live_chat_to_triad(
            &mut prog.triad_seats,
            &self.threads,
            &self.beads_hub.policy.config,
        );
        let live = self.beads_live_activity();
        let tier_accent = prog.tier.accent();

        // ── Agent & Diagnostics Telemetry ─────────────────────────────────
        let running = self.threads.iter().filter(|t| t.running).count();
        let agent_load_ratio = if self.threads.is_empty() {
            0.0
        } else {
            ((running as f32) / (self.threads.len().min(6) as f32)).clamp(0.0, 1.0)
        };
        let diag_health_ratio = if self.lsp_errors > 0 {
            (1.0 - (self.lsp_errors.min(10) as f32) * 0.09).clamp(0.1, 0.9)
        } else if self.lsp_warnings > 0 {
            (1.0 - (self.lsp_warnings.min(10) as f32) * 0.03).clamp(0.7, 0.95)
        } else {
            1.0
        };
        let diag_pct = (diag_health_ratio * 100.0).round() as u32;
        let diag_accent = if self.lsp_errors > 0 {
            c::red()
        } else if self.lsp_warnings > 0 {
            c::yellow()
        } else {
            c::green()
        };

        // ── Row 0: Slim Command Strip ─────────────────────────────────────
        let status_badge = if self.lsp_errors > 0 {
            hud_badge(
                "dash-hero-health",
                format!("{} Errors", self.lsp_errors),
                c::red(),
                false,
            )
        } else if live.convoy_running {
            let label = if running > 0 {
                format!(
                    "Convoy · {} active · {} chat",
                    live.active_workers, running
                )
            } else {
                format!("Convoy · {} active", live.active_workers)
            };
            hud_badge("dash-hero-health", label, c::purple(), true)
        } else if running > 0 {
            hud_badge(
                "dash-hero-health",
                format!("{running} Active"),
                primary,
                true,
            )
        } else if live.convoy_paused {
            hud_badge("dash-hero-health", "Convoy Paused", c::yellow(), false)
        } else {
            hud_badge("dash-hero-health", "Nominal", c::green(), false)
        };

        let enf = self.beads_hub.policy.config.enforcement;
        let enf_color = match enf {
            backend::BeadsEnforcementMode::Strict => c::red(),
            backend::BeadsEnforcementMode::Required => c::green(),
            backend::BeadsEnforcementMode::Off => c::text_muted(),
        };
        let enf_badge = hud_badge(
            "dash-hero-beads-policy",
            format!("Beads {}", enf.label()),
            enf_color,
            false,
        );

        let primary_cta = if prog.ready_beads > 0 {
            HudButton::new("dash-claim-next", "Claim Next Quest")
                .icon(IconName::Play)
                .accent(tier_accent)
                .primary()
                .meta(format!("{}", prog.ready_beads))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.beads_claim_next_in_chat(window, cx);
                }))
                .build()
        } else {
            HudButton::new("dash-new-chat", "New Chat")
                .icon(IconName::Plus)
                .accent(primary)
                .primary()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.new_thread(cx);
                    this.show_view(ViewKind::Chat, cx);
                }))
                .build()
        };

        let remote_badge = self.remote_active_badge();
        let remote_active = remote_badge.is_some();
        let command_strip = v_flex()
            .w_full()
            .overflow_hidden()
            .chamfer_panel()
            .border_1()
            .border_color(if live.is_actively_working() {
                (if live.convoy_running {
                    c::purple()
                } else {
                    primary
                })
                .opacity(0.55)
            } else {
                c::border().opacity(0.65)
            })
            .bg(HudMaterial::panel(c::surface(), primary, 0.35, 0.0))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_3p5()
                    .py_2p5()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_semibold()
                                            .text_color(c::text())
                                            .truncate()
                                            .child(workspace_name.clone()),
                                    )
                                    .child(status_badge)
                                    .child(enf_badge)
                                    .when(live.unread_mail > 0, |row| {
                                        row.child(
                                            h_flex()
                                                .id("dash-cmd-mail")
                                                .items_center()
                                                .gap_1()
                                                .px_2()
                                                .h(px(20.))
                                                .chamfer_badge()
                                                .border_1()
                                                .border_color(c::yellow().opacity(0.50))
                                                .bg(c::yellow().opacity(0.14))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(c::yellow().opacity(0.24)))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.show_view(ViewKind::Beads, cx);
                                                }))
                                                .child(dot(c::yellow()))
                                                .child(
                                                    div()
                                                        .text_caption()
                                                        .font_semibold()
                                                        .text_color(c::yellow())
                                                        .child(format!("{} mail", live.unread_mail)),
                                                ),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .truncate()
                                    .child(workspace_path),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .flex_none()
                            .child(primary_cta)
                            .child(
                                HudButton::new(
                                    "dash-hero-remote",
                                    if remote_active {
                                        "Remote Live"
                                    } else {
                                        "Tailscale QR"
                                    },
                                )
                                .icon(IconName::Globe)
                                .accent(if remote_active { c::green() } else { primary })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.settings_category = SettingsCategory::RemoteAccess;
                                    this.show_view(ViewKind::Settings, cx);
                                    this.refresh_remote_status(cx);
                                }))
                                .build(),
                            )
                            .child(
                                HudButton::new("dash-hero-editor", "Editor")
                                    .icon(IconName::FileText)
                                    .accent(primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_view(ViewKind::Editor, cx)
                                    }))
                                    .build(),
                            )
                            .child(
                                HudButton::new("dash-refresh", "Sync")
                                    .icon(IconName::RefreshCw)
                                    .accent(primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_forge_status(cx);
                                        this.refresh_beads_hub(cx);
                                        this.load_velum_skills(cx);
                                        cx.notify();
                                    }))
                                    .build(),
                            ),
                    ),
            )
            .child(motion::busy_line(
                "dash-cmd-busy",
                live.is_actively_working(),
                if live.convoy_running {
                    c::purple()
                } else {
                    primary
                },
            ));

        // ── Row 1: Gamified Progression Hero Stage + Streak/Combo Card ────
        let next_rank_note = match prog.next_tier_title {
            Some(next) => format!("{} XP to {next}", format_xp(prog.xp_to_next_tier)),
            None => "Max Tier Reached".into(),
        };
        let tier_pct = (prog.tier_progress_ratio * 100.0).round() as u32;

        let unlocked_count = prog.achievements.iter().filter(|a| a.unlocked).count();
        let achievements_strip =
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_1p5()
                .children(prog.achievements.iter().enumerate().map(|(ix, ach)| {
                    let col = if ach.unlocked {
                        tier_accent
                    } else {
                        c::text_placeholder()
                    };
                    let hint = ach.hint;
                    let pill = h_flex()
                        .id(ach.id)
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py(px(3.))
                        .chamfer_badge()
                        .border_1()
                        .border_color(if ach.unlocked {
                            col.opacity(0.60)
                        } else {
                            c::border().opacity(0.38)
                        })
                        .bg(if ach.unlocked {
                            col.opacity(0.16)
                        } else {
                            c::editor_dark().opacity(0.45)
                        })
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(hint).build(window, cx)
                        })
                        .child(
                            Icon::new(if ach.unlocked {
                                IconName::CircleCheck
                            } else {
                                IconName::Info
                            })
                            .size(px(10.))
                            .text_color(col),
                        )
                        .child(
                            div()
                                .text_caption()
                                .font_semibold()
                                .text_color(if ach.unlocked {
                                    c::text()
                                } else {
                                    c::text_subtle()
                                })
                                .child(ach.title),
                        );
                    motion::appear_stagger(
                        ("dash-ach-in", gen.wrapping_mul(16).wrapping_add(ix as u64)),
                        ix,
                        35,
                        4.0,
                        pill,
                    )
                }));

        let hero_surface = c::surface();
        let rank_hero_card = v_flex()
            .flex_grow_1()
            .flex_basis(px(440.))
            .min_w(px(280.))
            .p_4()
            .gap_3()
            .justify_between()
            .chamfer_stage()
            .border_1()
            .border_color(tier_accent.opacity(0.48))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_4()
                    .child(emblem_ring_dial(
                        ("dash-rank-ring", gen),
                        ("dash-rank-emblem", gen),
                        px(98.),
                        px(62.),
                        prog.tier_progress_ratio,
                        prog.tier.emblem_asset(),
                        tier_accent,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                h_flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_caption()
                                            .font_semibold()
                                            .text_color(tier_accent)
                                            .child(format!(
                                                "{} · LVL {}",
                                                prog.tier.roman(),
                                                prog.level
                                            )),
                                    )
                                    .child(hud_badge(
                                        "dash-rank-xp-chip",
                                        format!("{} XP", format_xp(prog.total_xp)),
                                        tier_accent,
                                        false,
                                    ))
                                    .child(
                                        div().text_caption().text_color(c::text_subtle()).child(
                                            format!(
                                                "{}/{} achievements",
                                                unlocked_count,
                                                prog.achievements.len()
                                            ),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .line_height(px(28.))
                                    .font_semibold()
                                    .text_color(c::text())
                                    .truncate()
                                    .child(prog.tier.title()),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .truncate()
                                    .child(format!(
                                        "Beads +{} · Memories +{} · Discipline +{} · {}/{} shipped",
                                        format_xp(prog.bead_xp),
                                        format_xp(prog.memory_xp),
                                        format_xp(prog.compliance_xp),
                                        prog.closed_beads,
                                        prog.total_beads,
                                    )),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_muted())
                                    .child(format!("Rank Progress ({tier_pct}%)")),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(tier_accent)
                                    .child(next_rank_note),
                            ),
                    )
                    .child(hud_gauge_bar_animated(
                        ("dash-rank-xp-bar", gen),
                        prog.tier_progress_ratio,
                        24,
                        tier_accent,
                        px(7.),
                    )),
            )
            .child(achievements_strip)
            .with_animation(
                ("dash-hero-beam", gen),
                Animation::new(StdDuration::from_millis(760)).with_easing(motion::ease_out_expo),
                move |el, t| {
                    let beam_x = motion::lerp(0.08, 0.28, motion::clamp01(t));
                    let grid_amp = motion::lerp(0.25, 0.58, motion::clamp01(t));
                    el.bg(HudMaterial::stage(
                        hero_surface,
                        tier_accent,
                        grid_amp,
                        beam_x,
                    ))
                },
            );

        // Right Momentum Card: Streak Flame + Combo Multiplier + 7-Day Activity Strip
        let flame_accent = c::yellow();
        let combo_str = format!("{:.2}x", prog.combo_multiplier);
        let streak_headline = if prog.current_streak_days == 0 {
            "No Active Streak".into()
        } else if prog.current_streak_days == 1 {
            "1 Day Streak".into()
        } else {
            format!("{} Day Streak", prog.current_streak_days)
        };

        let momentum_card = v_flex()
            .flex_grow_1()
            .flex_basis(px(286.))
            .min_w(px(240.))
            .p_3()
            .gap_2p5()
            .justify_between()
            .chamfer_panel()
            .border_1()
            .border_color(if prog.combo_multiplier > 1.0 {
                flame_accent.opacity(0.55)
            } else {
                c::border().opacity(0.60)
            })
            .bg(HudMaterial::panel(c::surface(), flame_accent, 0.50, 0.9))
            // Header: Custom Flame Emblem + Streak + Combo Multiplier
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(40.))
                                    .flex_none()
                                    .rounded(px(9.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .border_1()
                                    .border_color(flame_accent.opacity(0.38))
                                    .bg(c::editor_dark().opacity(0.88))
                                    .child(
                                        img("velum/dashboard/streak_flame.png")
                                            .size(px(30.))
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_meta()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .truncate()
                                            .child(streak_headline),
                                    )
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child(format!("Best {}d", prog.best_streak_days)),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .items_end()
                            .flex_none()
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(17.))
                                    .line_height(px(20.))
                                    .font_semibold()
                                    .text_color(flame_accent)
                                    .child(combo_str),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child("COMBO"),
                            ),
                    ),
            )
            // Combo Bonus Perks list
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .children(prog.combo_perks.iter().map(|perk| {
                        let col = if perk.active {
                            c::green()
                        } else {
                            c::text_placeholder()
                        };
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .py(px(3.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(if perk.active {
                                col.opacity(0.40)
                            } else {
                                c::border().opacity(0.35)
                            })
                            .bg(if perk.active {
                                col.opacity(0.10)
                            } else {
                                c::editor_dark().opacity(0.55)
                            })
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(div().size(px(6.)).rounded_full().bg(col))
                                    .child(
                                        div()
                                            .text_caption()
                                            .font_semibold()
                                            .text_color(if perk.active {
                                                c::text()
                                            } else {
                                                c::text_subtle()
                                            })
                                            .child(perk.label.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(if perk.active {
                                        flame_accent
                                    } else {
                                        c::text_subtle()
                                    })
                                    .child(perk.bonus_str.clone()),
                            )
                    })),
            )
            // 7-Day Animated Vertical Velocity Spark-Column Strip
            .child({
                let max_day = prog
                    .week_pips
                    .iter()
                    .map(|p| p.completions)
                    .max()
                    .unwrap_or(1)
                    .max(1) as f32;
                let week_total: u64 = prog.week_pips.iter().map(|p| p.completions).sum();
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child("7-Day Velocity"),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(if week_total > 0 {
                                        flame_accent
                                    } else {
                                        c::text_subtle()
                                    })
                                    .child(format!("{week_total} shipped")),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1()
                            .items_end()
                            .children(prog.week_pips.iter().enumerate().map(|(ix, pip)| {
                                let lit = pip.completions > 0;
                                let norm = (pip.completions as f32 / max_day).clamp(0.0, 1.0);
                                let target_h = if lit {
                                    (12.0 + norm * 20.0).clamp(12.0, 32.0)
                                } else {
                                    6.0
                                };
                                let intensity = (0.38 + norm * 0.52).clamp(0.38, 0.95);
                                let bar_id = (
                                    "dash-vel-bar",
                                    gen.wrapping_mul(16).wrapping_add(ix as u64),
                                );
                                v_flex()
                                    .flex_1()
                                    .items_center()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(34.))
                                            .flex()
                                            .items_end()
                                            .justify_center()
                                            .child(
                                                div()
                                                    .w_full()
                                                    .rounded(px(4.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .border_1()
                                                    .border_color(if pip.is_today {
                                                        flame_accent.opacity(0.85)
                                                    } else if lit {
                                                        flame_accent.opacity(0.48)
                                                    } else {
                                                        c::border().opacity(0.35)
                                                    })
                                                    .bg(if lit {
                                                        flame_accent.opacity(intensity * 0.36)
                                                    } else {
                                                        c::editor_dark().opacity(0.60)
                                                    })
                                                    .when(lit, |b| {
                                                        b.child(
                                                            div()
                                                                .font_family(MONO)
                                                                .text_caption()
                                                                .font_semibold()
                                                                .text_color(c::text())
                                                                .child(pip.completions.to_string()),
                                                        )
                                                    })
                                                    .with_animation(
                                                        bar_id,
                                                        Animation::new(StdDuration::from_millis(
                                                            420 + (ix as u64) * 38,
                                                        ))
                                                        .with_easing(motion::staggered_curve(
                                                            ((ix as f32) * 0.08).min(0.5),
                                                            motion::ease_out_expo,
                                                        )),
                                                        move |bar, t| {
                                                            let cur = motion::lerp(
                                                                3.0,
                                                                target_h,
                                                                motion::clamp01(t),
                                                            );
                                                            bar.h(px(cur))
                                                                .opacity(motion::clamp01(0.25 + t * 0.75))
                                                        },
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_caption()
                                            .font_semibold()
                                            .text_color(if pip.is_today {
                                                flame_accent
                                            } else {
                                                c::text_subtle()
                                            })
                                            .child(pip.short_day),
                                    )
                            })),
                    )
            });

        let hero_row = h_flex()
            .w_full()
            .flex_wrap()
            .items_stretch()
            .gap_2p5()
            .child(rank_hero_card)
            .child(momentum_card);

        // ── Row 2: Live Triad Roster Telemetry (3 Equal-Width Role Cards) ─
        let triad_row = h_flex()
            .w_full()
            .flex_wrap()
            .items_stretch()
            .gap_2p5()
            .child(triad_roster_card(&prog.triad_seats[0], gen, cx))
            .child(triad_roster_card(&prog.triad_seats[1], gen, cx))
            .child(triad_roster_card(&prog.triad_seats[2], gen, cx));

        // ── Row 3: Active Quest Board & Convoy Operations Deck ────────────
        let quest_board_badge = hud_badge(
            "dash-b-quests",
            format!(
                "{} Active · {} Ready",
                prog.in_progress_beads, prog.ready_beads
            ),
            if !live.is_actively_working() && prog.ready_beads > 0 {
                primary
            } else {
                c::green()
            },
            live.is_actively_working(),
        );

        let mut quest_list = v_flex().flex_1().w_full().gap_1p5();
        if prog.active_quests.is_empty() {
            quest_list = quest_list.child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .py_5()
                    .gap_1p5()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c::green().opacity(0.35))
                    .bg(c::editor_dark().opacity(0.65))
                    .child(
                        Icon::new(IconName::CircleCheck)
                            .size(px(22.))
                            .text_color(c::green()),
                    )
                    .child(
                        div()
                            .text_label()
                            .font_semibold()
                            .text_color(c::text())
                            .child(if prog.initialized {
                                "All Active Quests Cleared"
                            } else {
                                "Initialize Velum Beads to Unlock Quests"
                            }),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .child("Create a bead or pour a molecule in Beads Mission Control."),
                    ),
            );
        } else {
            for (idx, q) in prog.active_quests.iter().enumerate() {
                let live_exec = if q.status == "in_progress" {
                    if let Some(w) = self.beads_worker_running_for(&q.id) {
                        let phase = if !w.phase.trim().is_empty() {
                            w.phase.trim().to_owned()
                        } else {
                            w.status.clone()
                        };
                        let is_silent = w.is_silent || phase == "silent_warn";
                        Some(QuestLiveExec {
                            phase,
                            active_tool: w
                                .active_tool
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned),
                            elapsed: format_elapsed_rfc3339(&w.started_at),
                            is_silent,
                        })
                    } else {
                        self.threads
                            .iter()
                            .find(|t| {
                                t.running && t.active_bead_id.as_deref() == Some(q.id.as_str())
                            })
                            .map(|t| QuestLiveExec {
                                phase: t.monitor.phase.short_label().to_owned(),
                                active_tool: t
                                    .monitor
                                    .active_tools
                                    .first()
                                    .map(|tool| tool.name.clone()),
                                elapsed: Some(format_elapsed_live(t.monitor.elapsed())),
                                is_silent: false,
                            })
                    }
                } else {
                    None
                };
                quest_list = quest_list.child(quest_row_card(q, idx, gen, live_exec.as_ref(), cx));
            }
        }

        let quest_board = HudPanel::new("Quest Board")
            .kicker("Active Bounties")
            .icon(IconName::LayoutDashboard)
            .accent(primary)
            .badge(quest_board_badge)
            .rail_span(0.38)
            .child(quest_list)
            .child(
                div()
                    .pt_0p5()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .child(format!(
                        "Bounties reflect active {:.2}x combo multiplier",
                        prog.combo_multiplier
                    )),
            )
            .footer_action(
                HudButton::new("dash-open-beads-quests", "All Quests")
                    .icon(IconName::ArrowRight)
                    .accent(primary)
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.show_view(ViewKind::Beads, cx)))
                    .build(),
            )
            .build();

        // Right Card: Convoy & Mandatory Compliance Deck
        let convoy_running = self
            .beads_hub
            .convoy_run
            .as_ref()
            .filter(|r| matches!(r.status.as_str(), "running" | "paused" | "stopping"));
        let convoy_badge = if let Some(run) = convoy_running {
            hud_badge(
                "dash-b-convoy",
                format!("{} · {} active", run.status, run.active_count),
                c::purple(),
                run.status == "running",
            )
        } else if !prog.convoys.is_empty() {
            hud_badge(
                "dash-b-convoy",
                format!("{} Active", prog.convoys.len()),
                c::purple(),
                false,
            )
        } else {
            hud_badge("dash-b-convoy", "Standby", c::green(), false)
        };

        let mut convoy_body = v_flex().flex_1().w_full().gap_2();

        // Live Convoy Runner Telemetry (if running)
        if let Some(run) = convoy_running {
            let total_w = run
                .waves
                .iter()
                .map(|w| w.nodes.len())
                .sum::<usize>()
                .max(1);
            let run_ratio = (run
                .waves
                .iter()
                .flat_map(|w| &w.nodes)
                .filter(|n| n.status == "closed")
                .count() as f32
                / total_w as f32)
                .clamp(0.0, 1.0);
            convoy_body = convoy_body.child(
                v_flex()
                    .w_full()
                    .p_2p5()
                    .gap_1p5()
                    .chamfer_tile()
                    .border_1()
                    .border_color(c::purple().opacity(0.55))
                    .bg(HudMaterial::tile(c::editor_dark(), c::purple(), 0.30, 0.4))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_meta()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(format!(
                                        "Autonomous Convoy ({})",
                                        if run.triad_routing {
                                            "Triad Routed"
                                        } else {
                                            run.provider.as_str()
                                        }
                                    )),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_caption()
                                    .text_color(c::purple())
                                    .child(format!(
                                        "{} done · {} active · {} err",
                                        run.completed_count, run.active_count, run.failed_count
                                    )),
                            ),
                    )
                    .child(hud_gauge_bar_animated(
                        ("dash-convoy-run-bar", gen),
                        run_ratio,
                        16,
                        c::purple(),
                        px(5.),
                    )),
            );
        }

        // Active Epics / Convoys / Molecules Cards
        if prog.convoys.is_empty() && convoy_running.is_none() {
            convoy_body = convoy_body.child(
                v_flex()
                    .w_full()
                    .p_2p5()
                    .gap_1()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c::border().opacity(0.45))
                    .bg(c::editor_dark().opacity(0.60))
                    .child(
                        div()
                            .text_meta()
                            .font_semibold()
                            .text_color(c::text())
                            .child("No Active Convoys or Epics"),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(c::text_subtle())
                            .child("Batch multi-bead missions into a Convoy or pour a Molecule template for parallel Triad execution."),
                    ),
            );
        } else {
            for (idx, cv) in prog.convoys.iter().enumerate() {
                let ratio = if cv.total > 0 {
                    (cv.done as f32 / cv.total as f32).clamp(0.0, 1.0)
                } else {
                    0.15
                };
                let progress_label = if cv.total > 0 {
                    format!("{}/{} steps", cv.done, cv.total)
                } else {
                    "In Progress".into()
                };
                convoy_body = convoy_body.child(
                    v_flex()
                        .id(("dash-convoy-card", idx))
                        .w_full()
                        .p_2p5()
                        .gap_1p5()
                        .chamfer_tile()
                        .border_1()
                        .border_color(c::border().opacity(0.55))
                        .bg(HudMaterial::tile(c::editor_dark(), c::purple(), 0.12, 0.0))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(c::purple().opacity(0.18))
                                                .font_family(MONO)
                                                .text_caption()
                                                .font_semibold()
                                                .text_color(c::purple())
                                                .flex_none()
                                                .child(cv.kind.to_uppercase()),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO)
                                                .text_caption()
                                                .text_color(c::text_subtle())
                                                .flex_none()
                                                .child(cv.id.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_caption()
                                        .font_semibold()
                                        .text_color(c::yellow())
                                        .flex_none()
                                        .child(format!("+{} XP", format_xp(cv.bounty_xp))),
                                ),
                        )
                        .child(
                            div()
                                .text_meta()
                                .font_semibold()
                                .text_color(c::text())
                                .truncate()
                                .child(cv.title.clone()),
                        )
                        .child(hud_gauge_animated(
                            SharedString::from(format!("dash-convoy-g-{idx}-{gen}")),
                            "Mission Progress",
                            progress_label,
                            ratio,
                            16,
                            c::purple(),
                        )),
                );
            }
        }

        // Mandatory Beads Discipline & Triad Routing Summary Box
        let comp_pct = (prog.compliance_ratio * 100.0).round() as u32;
        let stats = &self.beads_hub.policy.stats;
        convoy_body = convoy_body.child(
            v_flex()
                .w_full()
                .p_2p5()
                .gap_1p5()
                .rounded(px(8.))
                .border_1()
                .border_color(c::border().opacity(0.45))
                .bg(c::editor_dark().opacity(0.70))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_caption()
                                .font_semibold()
                                .text_color(c::text_muted())
                                .child(format!(
                                    "Mandatory Policy: {} · Triad Routing {}",
                                    enf.label(),
                                    if self.beads_hub.policy.config.triad_routing_enabled {
                                        "ON"
                                    } else {
                                        "OFF"
                                    }
                                )),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_caption()
                                .font_semibold()
                                .text_color(if stats.off_bead_violations == 0 {
                                    c::green()
                                } else {
                                    c::yellow()
                                })
                                .child(format!("{comp_pct}% clean")),
                        ),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .child(format!(
                            "{} compliant turns · {} off-bead · {} escalations · {} waves",
                            stats.compliant_turns,
                            stats.off_bead_violations,
                            stats.specialist_escalations,
                            self.beads_hub.dag_waves.len(),
                        )),
                ),
        );

        let mut convoy_panel = HudPanel::new("Convoys & Discipline")
            .kicker("Operations")
            .icon(IconName::Cpu)
            .accent(c::purple())
            .badge(convoy_badge)
            .rail_span(0.38)
            .child(convoy_body);
        if prog.ready_beads > 0 && convoy_running.is_none() {
            convoy_panel = convoy_panel.footer_action(
                HudButton::new("dash-launch-convoy", "Launch Convoy")
                    .icon(IconName::Play)
                    .accent(c::purple())
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_autonomous_convoy(None, cx);
                    }))
                    .build(),
            );
        }
        let convoy_deck = convoy_panel
            .footer_action(
                HudButton::new("dash-open-beads-hub", "Open Beads Hub")
                    .icon(IconName::ArrowRight)
                    .accent(c::purple())
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| this.show_view(ViewKind::Beads, cx)))
                    .build(),
            )
            .build();

        let operations_row = h_flex()
            .w_full()
            .flex_wrap()
            .items_stretch()
            .gap_3()
            .child(quest_board)
            .child(convoy_deck);

        // ── Row 4: Compact Subsystems Ring Strip ──────────────────────────
        let beads_pct = (prog.completion_ratio * 100.0).round() as u32;
        let show_forge_ring = forge_ready || forge_assets_count > 0;
        let second_ring = if show_forge_ring {
            MiniRingSpec {
                id: "dash-kpi-qa",
                index: 1,
                title: "Velum Forge",
                sub: if forge_known {
                    format!("{forge_qa_pass}/{forge_assets_count} QA pass")
                } else {
                    "Scanning…".into()
                },
                ring_value: if forge_known {
                    format!("{forge_qa_pct}%")
                } else {
                    "—".into()
                },
                ratio: forge_qa_ratio,
                accent: primary,
                target: DashTarget::ForgeExtension,
                gen,
            }
        } else {
            MiniRingSpec {
                id: "dash-kpi-remote",
                index: 1,
                title: "Tailscale & QR",
                sub: remote_badge
                    .clone()
                    .unwrap_or_else(|| "1-click phone pairing".into()),
                ring_value: if remote_active {
                    "ON".into()
                } else {
                    "QR".into()
                },
                ratio: if remote_active { 1.0 } else { 0.35 },
                accent: if remote_active { c::green() } else { primary },
                target: DashTarget::RemoteSettings,
                gen,
            }
        };

        let subsystems_strip = h_flex()
            .w_full()
            .flex_wrap()
            .gap_2p5()
            .child(mini_ring_stat(
                MiniRingSpec {
                    id: "dash-kpi-beads",
                    index: 0,
                    title: "Beads Graph",
                    sub: format!("{}/{} closed", prog.closed_beads, prog.total_beads),
                    ring_value: format!("{beads_pct}%"),
                    ratio: prog.completion_ratio,
                    accent: tier_accent,
                    target: DashTarget::View(ViewKind::Beads),
                    gen,
                },
                cx,
            ))
            .child(mini_ring_stat(second_ring, cx))
            .child(mini_ring_stat(
                MiniRingSpec {
                    id: "dash-kpi-health",
                    index: 2,
                    title: "Diagnostics",
                    sub: if self.lsp_errors == 0 {
                        format!("Clean · {} warn", self.lsp_warnings)
                    } else {
                        format!("{} err · {} warn", self.lsp_errors, self.lsp_warnings)
                    },
                    ring_value: format!("{diag_pct}%"),
                    ratio: diag_health_ratio,
                    accent: diag_accent,
                    target: DashTarget::View(ViewKind::Editor),
                    gen,
                },
                cx,
            ))
            .child(mini_ring_stat(
                MiniRingSpec {
                    id: "dash-kpi-agent",
                    index: 3,
                    title: "AI Runtime",
                    sub: format!(
                        "{} threads · {} mem",
                        self.threads.len(),
                        prog.memories_count
                    ),
                    ring_value: format!("{running}"),
                    ratio: agent_load_ratio.max(if !self.threads.is_empty() { 0.2 } else { 0.0 }),
                    accent: c::green(),
                    target: DashTarget::View(ViewKind::Chat),
                    gen,
                },
                cx,
            ));

        let deck = v_flex()
            .w_full()
            .max_w(px(1440.))
            .mx_auto()
            .gap_3()
            .child(motion::appear_stagger(
                ("dash-stagger-0", gen),
                0,
                35,
                6.0,
                command_strip,
            ))
            .child(motion::spring_stagger(
                ("dash-stagger-1", gen),
                1,
                40,
                9.0,
                hero_row,
            ))
            .child(triad_row)
            .child(motion::appear_stagger(
                ("dash-stagger-dispatch", gen),
                3,
                40,
                8.0,
                div().w_full().child(self.dispatch_panel(cx)),
            ))
            .child(motion::appear_stagger(
                ("dash-stagger-3", gen),
                4,
                40,
                8.0,
                operations_row,
            ))
            .child(subsystems_strip);

        let content = v_flex()
            .id("dashboard-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .bg(HudMaterial::stage(c::editor_dark(), primary, 0.35, 0.25))
            .p_4()
            .child(deck)
            .into_any_element();

        self.panel_frame("Dashboard", content, cx)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Unit Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use gpui::AssetSource as _;
    use serde_json::json;

    use super::{
        bead_xp_value, compute_beads_progression, compute_streaks, format_xp, RankTier,
        TriadSeatKind,
    };
    use crate::backend::{BeadsEnforcementMode, BeadsPolicySnapshot};
    use crate::bootstrap::VelumAssets;
    use std::collections::BTreeSet;

    #[test]
    fn rank_tier_ladder_is_monotonic_and_covers_all_xp_ranges() {
        assert_eq!(RankTier::from_xp(0), RankTier::Initiate);
        assert_eq!(RankTier::from_xp(599), RankTier::Initiate);
        assert_eq!(RankTier::from_xp(600), RankTier::Beadsmith);
        assert_eq!(RankTier::from_xp(1_800), RankTier::Vanguard);
        assert_eq!(RankTier::from_xp(3_600), RankTier::Architect);
        assert_eq!(RankTier::from_xp(6_400), RankTier::TriadWarden);
        assert_eq!(RankTier::from_xp(10_500), RankTier::BeadSovereign);
        assert_eq!(RankTier::from_xp(99_999), RankTier::BeadSovereign);

        for pair in RankTier::ALL.windows(2) {
            assert!(pair[0].min_xp() < pair[1].min_xp());
            assert_eq!(pair[0].next(), Some(pair[1]));
        }
        assert_eq!(RankTier::BeadSovereign.next(), None);
    }

    #[test]
    fn bead_xp_rewards_kind_priority_summary_and_specialist_craft() {
        assert_eq!(bead_xp_value("wisp", 3, false, false), 50);
        assert_eq!(bead_xp_value("task", 2, true, false), 145);
        assert_eq!(bead_xp_value("feature", 1, true, true), 260);
        assert_eq!(bead_xp_value("epic", 0, true, true), 410);
    }

    #[test]
    fn streak_engine_tracks_current_and_best_runs() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let days: BTreeSet<NaiveDate> = [
            NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 12).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 16).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
        ]
        .into_iter()
        .collect();
        let (cur, best) = compute_streaks(&days, today);
        assert_eq!(cur, 3);
        assert_eq!(best, 4);
    }

    #[test]
    fn progression_computes_xp_combo_triad_and_quests_from_snapshot() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let snap = json!({
            "prime": {
                "initialized": true,
                "counts": {
                    "total": 4,
                    "closed": 3,
                    "in_progress": 1,
                    "ready": 0
                },
                "convoys": [
                    { "id": "vb-0f0b", "kind": "epic", "title": "Redo Home Dashboard", "done": 1, "total": 3 }
                ]
            },
            "beads": [
                {
                    "id": "vb-1",
                    "title": "Orchestrate launch",
                    "kind": "epic",
                    "status": "closed",
                    "priority": 1,
                    "assignee": "muse",
                    "labels": ["architecture"],
                    "close_summary": "Orchestrated and shipped all triad sub-beads cleanly.",
                    "closed_at": "2026-12-15T12:00:00Z",
                    "updated_at": "2026-12-15T12:00:00Z"
                },
                {
                    "id": "vb-2",
                    "title": "Implement UI panel",
                    "kind": "feature",
                    "status": "closed",
                    "priority": 1,
                    "assignee": "antigravity",
                    "labels": ["ui"],
                    "close_summary": "Implemented full GPUI panel with unit tests passing.",
                    "closed_at": "2026-12-16T12:00:00Z",
                    "updated_at": "2026-12-16T12:00:00Z"
                },
                {
                    "id": "vb-3",
                    "title": "Craft shader emblems",
                    "kind": "task",
                    "status": "closed",
                    "priority": 0,
                    "assignee": "codex",
                    "labels": ["asset", "hard"],
                    "close_summary": "Delivered high-resolution transparent PNG emblems.",
                    "closed_at": "2026-12-17T01:00:00Z",
                    "updated_at": "2026-12-17T01:00:00Z"
                },
                {
                    "id": "vb-0f0b",
                    "title": "Redo Home Dashboard",
                    "kind": "epic",
                    "status": "in_progress",
                    "priority": 1,
                    "assignee": "antigravity",
                    "labels": ["asset", "dashboard", "hard"],
                    "updated_at": "2026-12-17T02:00:00Z"
                }
            ],
            "ready": [],
            "hooks": [
                { "agent": "antigravity", "bead_id": "vb-0f0b", "role": "polecat" }
            ],
            "memories": [
                { "key": "k1", "fact": "f1", "updated_at": "2026-12-17T01:00:00Z" },
                { "key": "k2", "fact": "f2", "updated_at": "2026-12-17T01:00:00Z" }
            ]
        });

        let mut policy = BeadsPolicySnapshot::default();
        policy.config.enforcement = BeadsEnforcementMode::Required;
        policy.stats.compliant_turns = 4;
        policy.stats.off_bead_violations = 0;

        let prog = compute_beads_progression(Some(&snap), &policy, None, true, today);
        assert!(prog.initialized);
        // vb-1: 250+50+25+35 = 360; vb-2: 150+50+25 = 225; vb-3: 100+100+25+35 = 260 -> 845 bead XP
        assert_eq!(prog.bead_xp, 845);
        assert_eq!(prog.memory_xp, 80);
        assert_eq!(prog.compliance_xp, 60);
        assert_eq!(prog.total_xp, 985);
        assert_eq!(prog.tier, RankTier::Beadsmith);
        assert_eq!(prog.current_streak_days, 3);
        // 1.0 base + 0.30 (3d streak) + 0.40 (all 3 Triad roles) + 0.25 (Zero-Drift) = 1.95x
        assert!((prog.combo_multiplier - 1.95).abs() < 0.001);
        assert_eq!(prog.triad_seats[0].closed_count, 1);
        assert_eq!(prog.triad_seats[1].closed_count, 1);
        assert_eq!(prog.triad_seats[2].closed_count, 1);
        assert_eq!(
            prog.triad_seats[1]
                .pinned_bead
                .as_ref()
                .map(|(id, _)| id.as_str()),
            Some("vb-0f0b")
        );
        assert_eq!(prog.active_quests.len(), 1);
        assert!(prog.active_quests[0].is_hooked);
        assert!(prog.active_quests[0].boosted_xp > prog.active_quests[0].base_xp);
        assert_eq!(prog.convoys.len(), 1);
        assert_eq!(prog.week_pips.len(), 7);
        assert_eq!(format_xp(12_345), "12,345");
    }

    #[test]
    fn worker_slots_credit_their_provider() {
        assert_eq!(super::normalize_agent_base("codex-w12"), "codex");
        assert_eq!(super::normalize_agent_base("muse-w1"), "muse");
        assert_eq!(super::normalize_agent_base("agy-w2"), "antigravity");
    }

    #[test]
    fn all_custom_dashboard_png_assets_are_embedded_and_valid_png() {
        let mut paths: Vec<&'static str> = RankTier::ALL.iter().map(|t| t.emblem_asset()).collect();
        paths.extend([
            TriadSeatKind::Orchestrator.sigil_asset(),
            TriadSeatKind::Workhorse.sigil_asset(),
            TriadSeatKind::Specialist.sigil_asset(),
            "velum/dashboard/streak_flame.png",
        ]);
        for path in paths {
            let bytes = VelumAssets
                .load(path)
                .expect("asset source load should not error")
                .unwrap_or_else(|| panic!("missing embedded asset: {path}"));
            assert!(
                bytes.len() > 1024,
                "embedded asset {path} unexpectedly small ({} bytes)",
                bytes.len()
            );
            assert_eq!(
                &bytes[..8],
                b"\x89PNG\r\n\x1a\n",
                "embedded asset {path} is not a valid PNG"
            );
        }
    }
}
