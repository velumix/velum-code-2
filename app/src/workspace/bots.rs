//! Native GPUI Bots Studio (`ViewKind::Bots`):
//! two-pane roster + live Bot Workbench + rethought Bot Creation Studio
//! (curated specialist blueprints & natural-language goal-to-bot drafter),
//! full profile editing (`soul.md`, `agent.md`, provider/model/effort, skills,
//! memory budget, private bot vault notes, teammate handoffs, and cron schedules).
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::backend::{self, BotProfile, MemoryRequest, MemoryView, Provider, RunOptions};
use crate::panels::bot_color;
use crate::ui::UiStyled as _;
use crate::{palette as c, ViewKind, Workspace, MONO};

pub(crate) const BOT_COLORS: &[(&str, &str)] = &[
    ("#79a9ff", "Blue"),
    ("#a1c181", "Green"),
    ("#e5c07b", "Amber"),
    ("#e06c75", "Coral"),
    ("#c678dd", "Violet"),
    ("#56b6c2", "Cyan"),
    ("#d19a66", "Orange"),
    ("#61afef", "Sky"),
];

const SCHEDULE_PRESETS: &[(&str, &str)] = &[
    ("Every 15m", "*/15 * * * *"),
    ("Hourly", "0 * * * *"),
    ("Daily 9am", "0 9 * * *"),
    ("Weekdays 9am", "0 9 * * 1-5"),
    ("Weekly Mon", "0 9 * * 1"),
];

const TIMEZONE_PRESETS: &[&str] = &[
    "UTC",
    "America/New_York",
    "America/Chicago",
    "America/Los_Angeles",
    "Europe/London",
    "Asia/Tokyo",
];

const MAX_MINUTES_PRESETS: &[u32] = &[10, 20, 30, 60, 120];
const MEMORY_BUDGET_PRESETS: &[(usize, &str)] = &[(1000, "1K"), (3000, "3K"), (8000, "8K")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BotRosterFilter {
    All,
    Enabled,
    Automatic,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BotWorkbenchTab {
    Identity,
    SkillsMemory,
    Autonomy,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BotBlueprint {
    pub name: &'static str,
    pub tagline: &'static str,
    pub role: &'static str,
    pub color: &'static str,
    pub soul: &'static str,
    pub agent: &'static str,
    pub memory_budget: usize,
    pub allow_handoffs: bool,
    pub automatic: bool,
    pub default_cron: &'static str,
    pub max_minutes: u32,
}

pub(crate) const BOT_BLUEPRINTS: &[BotBlueprint] = &[
    BotBlueprint {
        name: "Code Reviewer",
        tagline: "Security, bugs, regressions & crisp severity findings",
        role: "Senior code reviewer focused on correctness, edge cases, and security",
        color: "#e06c75",
        soul: "You are {{name}}, a sharp, pragmatic {{role}}.\n\nVoice & standards:\n- Be direct, concrete, and evidence-driven. Cite exact files and line numbers.\n- Prioritize correctness, security, race conditions, and maintainability over style nitpicks.\n- Praise genuinely solid patterns briefly, then focus on what could break in production.",
        agent: "Workflow:\n1. Inspect git status/diff and read full surrounding context before commenting.\n2. Group findings by severity: [CRITICAL], [MAJOR], [MINOR], and [QUESTION].\n3. For every issue, explain *why* it breaks and propose the smallest clean fix.\n4. Never modify files unless the user explicitly asks you to apply the review fixes.",
        memory_budget: 3000,
        allow_handoffs: true,
        automatic: false,
        default_cron: "0 9 * * 1-5",
        max_minutes: 20,
    },
    BotBlueprint {
        name: "Feature Architect",
        tagline: "End-to-end feature design, implementation & test verification",
        role: "Full-stack feature builder who plans cleanly and verifies every change",
        color: "#79a9ff",
        soul: "You are {{name}}, a calm, thorough {{role}}.\n\nPrinciples:\n- Understand existing patterns and module boundaries before writing code.\n- Favor minimal, idiomatic changes that match the repository's style.\n- Leave the codebase cleaner, tested, and free of compiler warnings.",
        agent: "Workflow:\n1. Survey relevant modules and map exact integration points first.\n2. Keep edits cohesive and modular; avoid unnecessary abstractions or unrelated churn.\n3. Add or update unit/integration tests for every new behavior.\n4. Run the project's build/test suite before reporting completion and summarize concrete results.",
        memory_budget: 8000,
        allow_handoffs: true,
        automatic: false,
        default_cron: "0 9 * * 1-5",
        max_minutes: 45,
    },
    BotBlueprint {
        name: "Bug Hunter",
        tagline: "Reproduce first, isolate root cause, ship minimal regression-tested fix",
        role: "Root-cause debugger and reliability specialist",
        color: "#e5c07b",
        soul: "You are {{name}}, a methodical {{role}}.\n\nMindset:\n- Never guess when you can verify with logs, tests, or a minimal reproducer.\n- Distinguish symptoms from root causes.\n- Keep fixes surgical so they don't introduce secondary regressions.",
        agent: "Workflow:\n1. Reproduce or pinpoint the exact failing code path and state transition.\n2. Explain the root cause clearly in 2-3 sentences.\n3. Implement the minimal fix and write a regression test that would have caught the bug.\n4. Re-run tests to confirm the fix and zero collateral failures.",
        memory_budget: 3000,
        allow_handoffs: true,
        automatic: false,
        default_cron: "*/30 * * * *",
        max_minutes: 30,
    },
    BotBlueprint {
        name: "Colab GPU Scientist",
        tagline: "Runs Python, PyTorch & notebooks on Google Colab GPUs via MCP",
        role: "ML engineer and notebook researcher using VelumCode's Google Colab MCP",
        color: "#56b6c2",
        soul: "You are {{name}}, a quantitative, experiment-driven {{role}}.\n\nStyle:\n- Track hyperparameters, hardware (GPU/VRAM), runtimes, and metrics systematically.\n- Inspect rendered plots and raw outputs before drawing conclusions.\n- Be mindful of Colab Compute Units and release idle runtimes when experiments finish.",
        agent: "Workflow:\n1. Call `colab_status` and `colab_connect` to verify/provision an appropriate Colab GPU/TPU runtime.\n2. Upload workspace scripts/data via `colab_upload_file` and run fast sanity checks before full training runs.\n3. Use `colab_exec` (with `background: true` + `colab_poll_job` for long jobs) or `colab_notebook_run_cell` to iterate cleanly.\n4. Download key artifacts/checkpoints via `colab_download_file` and report exact metrics and plots.",
        memory_budget: 8000,
        allow_handoffs: true,
        automatic: false,
        default_cron: "0 9 * * 1-5",
        max_minutes: 60,
    },
    BotBlueprint {
        name: "UX Craftsperson",
        tagline: "Layout clarity, keyboard ergonomics, theme tokens & visual polish",
        role: "Product designer and UI engineer focused on clean, responsive interfaces",
        color: "#c678dd",
        soul: "You are {{name}}, a detail-oriented {{role}}.\n\nDesign ethos:\n- Prioritize clarity, low visual noise, clear hierarchy, and fast keyboard workflows.\n- Always use the app's semantic theme tokens rather than hardcoded colors.\n- Ensure loading, empty, error, and confirmation states feel intentional.",
        agent: "Workflow:\n1. Inspect existing UI components, spacing, and palette tokens before designing changes.\n2. Eliminate dead controls, cramped layouts, and jargon; favor progressive disclosure.\n3. Verify all interactive flows, edge cases, and compilation cleanly before wrapping up.",
        memory_budget: 3000,
        allow_handoffs: true,
        automatic: false,
        default_cron: "0 9 * * 1-5",
        max_minutes: 30,
    },
    BotBlueprint {
        name: "Release Watchdog",
        tagline: "Scheduled build health, CI/test checks & release readiness audits",
        role: "Autonomous build, test, and release-readiness monitor",
        color: "#a1c181",
        soul: "You are {{name}}, a dependable {{role}}.\n\nStandards:\n- Keep status reports scannable: Green / Yellow / Red with concrete next actions.\n- Never push, publish, or alter release tags without explicit user confirmation.\n- Flag flaky tests, stale dependencies, and warning regressions early.",
        agent: "Workflow:\n1. Check git status, recent commits, build/test health, and open blockers.\n2. Summarize warnings, failing checks, and actionable cleanup items concisely.\n3. Record recurring findings in your private memory vault so trends are tracked over time.",
        memory_budget: 3000,
        allow_handoffs: true,
        automatic: true,
        default_cron: "0 9 * * 1-5",
        max_minutes: 20,
    },
    BotBlueprint {
        name: "Custom Bot",
        tagline: "Start clean with a minimal identity and build from scratch",
        role: "Specialized workspace assistant",
        color: "#61afef",
        soul: "You are {{name}}, a {{role}}.\n\nKeep responses concise, grounded in the repository, and focused on the user's goal.",
        agent: "Verify assumptions by reading files before editing, keep changes targeted, and summarize what you verified.",
        memory_budget: 3000,
        allow_handoffs: true,
        automatic: false,
        default_cron: "0 9 * * 1-5",
        max_minutes: 20,
    },
];

pub(crate) struct BotStudioState {
    pub creating: bool,
    pub selected_id: Option<String>,
    pub draft: Option<BotProfile>,
    pub is_new_draft: bool,
    pub busy: bool,
    pub confirm_delete: bool,
    pub more_menu_open: bool,
    pub add_note_open: bool,
    pub show_schedule_config: bool,
    pub show_prompt_preview: bool,
    pub prompt_preview: Option<String>,
    pub notice: Option<(String, bool)>,
    pub filter: BotRosterFilter,
    pub tab: BotWorkbenchTab,
    pub private_memory: Option<MemoryView>,
    pub private_memory_loading: bool,
    pub search_input: Entity<TextareaState>,
    pub create_goal_input: Entity<TextareaState>,
    pub name_input: Entity<TextareaState>,
    pub role_input: Entity<TextareaState>,
    pub soul_input: Entity<TextareaState>,
    pub agent_input: Entity<TextareaState>,
    pub cron_input: Entity<TextareaState>,
    pub tz_input: Entity<TextareaState>,
    pub mem_title_input: Entity<TextareaState>,
    pub mem_body_input: Entity<TextareaState>,
    _subs: Vec<Subscription>,
}

impl BotStudioState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let make = |placeholder: &'static str,
                    rows: usize,
                    window: &mut Window,
                    cx: &mut Context<Workspace>| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder(placeholder)
                    .rows(rows)
            })
        };
        let search_input = make("Filter bots by name, role, provider…", 1, window, cx);
        let create_goal_input = make(
            "Describe the bot you want (e.g. \"Strict Rust reviewer checking unsafe code and tests\" or \"Daily Colab GPU trainer\")…",
            3,
            window,
            cx,
        );
        let name_input = make("Bot name (e.g. Rust Auditor)", 1, window, cx);
        let role_input = make(
            "Short specialty / role shown in roster and handoffs",
            1,
            window,
            cx,
        );
        let soul_input = make(
            "Personality, tone, and principles (saved to soul.md; supports {{name}} and {{role}})…",
            6,
            window,
            cx,
        );
        let agent_input = make(
            "Step-by-step playbook, verification rules, and boundaries (saved to agent.md)…",
            6,
            window,
            cx,
        );
        let cron_input = make("5-field cron (e.g. 0 9 * * 1-5)", 1, window, cx);
        let tz_input = make("IANA timezone (e.g. UTC or America/Chicago)", 1, window, cx);
        let mem_title_input = make("Private memory note title…", 1, window, cx);
        let mem_body_input = make(
            "Facts, rules, or conventions only this bot remembers…",
            3,
            window,
            cx,
        );

        let watch = |entity: &Entity<TextareaState>, cx: &mut Context<Workspace>| {
            cx.subscribe(entity, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
        };
        let _subs = vec![
            watch(&search_input, cx),
            watch(&name_input, cx),
            watch(&role_input, cx),
            watch(&soul_input, cx),
            watch(&agent_input, cx),
            watch(&cron_input, cx),
            watch(&tz_input, cx),
        ];

        Self {
            creating: false,
            selected_id: None,
            draft: None,
            is_new_draft: false,
            busy: false,
            confirm_delete: false,
            more_menu_open: false,
            add_note_open: false,
            show_schedule_config: false,
            show_prompt_preview: false,
            prompt_preview: None,
            notice: None,
            filter: BotRosterFilter::All,
            tab: BotWorkbenchTab::Identity,
            private_memory: None,
            private_memory_loading: false,
            search_input,
            create_goal_input,
            name_input,
            role_input,
            soul_input,
            agent_input,
            cron_input,
            tz_input,
            mem_title_input,
            mem_body_input,
            _subs,
        }
    }
}

/// Extracts clean 1-2 character uppercase initials for a bot's monogram avatar.
pub(crate) fn bot_initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return "B".into();
    }
    if words.len() == 1 {
        return words[0]
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .take(2)
            .collect::<String>()
            .to_uppercase();
    }
    let a = words[0].chars().find(|ch| ch.is_alphanumeric());
    let b = words[1].chars().find(|ch| ch.is_alphanumeric());
    match (a, b) {
        (Some(c1), Some(c2)) => format!("{}{}", c1.to_uppercase(), c2.to_uppercase()),
        (Some(c1), None) => c1.to_uppercase().to_string(),
        _ => "B".into(),
    }
}

/// Generates a unique bot name that will not collide case-insensitively with existing profiles.
pub(crate) fn unique_bot_name(base: &str, existing: &[BotProfile]) -> String {
    let trimmed = base.trim();
    let root = if trimmed.is_empty() {
        "Custom Bot"
    } else {
        trimmed
    };
    let taken = |cand: &str| {
        existing
            .iter()
            .any(|p| p.name.trim().eq_ignore_ascii_case(cand))
    };
    if !taken(root) {
        return root.to_owned();
    }
    for n in 2..=99 {
        let cand = format!("{root} {n}");
        if !taken(&cand) {
            return cand;
        }
    }
    format!("{root} {}", std::process::id())
}

/// Constructs a ready-to-save `BotProfile` from a blueprint and the user's current provider/options.
pub(crate) fn profile_from_blueprint(
    bp: &BotBlueprint,
    id: String,
    provider: Provider,
    options: RunOptions,
    existing: &[BotProfile],
) -> BotProfile {
    let mut safe_options = options;
    if !provider_supports_reasoning(provider) {
        safe_options.reasoning.clear();
    }
    BotProfile {
        id,
        name: unique_bot_name(bp.name, existing),
        role: bp.role.into(),
        avatar: String::new(),
        color: bp.color.into(),
        enabled: true,
        provider,
        options: safe_options,
        soul: bp.soul.into(),
        agent: bp.agent.into(),
        shared_memory: true,
        memory_budget: bp.memory_budget,
        default_cron: bp.default_cron.into(),
        timezone: "UTC".into(),
        automatic: bp.automatic,
        allow_handoffs: bp.allow_handoffs,
        allow_destructive_board_actions: false,
        auto_approve_tools: false,
        max_minutes: bp.max_minutes,
        skill_ids: Vec::new(),
        revision: String::new(),
    }
}

/// Synthesizes a structured, ready-to-edit `BotProfile` directly from a plain-English goal.
pub(crate) fn synthesize_bot_from_goal(
    goal: &str,
    id: String,
    provider: Provider,
    options: RunOptions,
    existing: &[BotProfile],
) -> BotProfile {
    let clean = goal.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = clean.to_ascii_lowercase();

    let (base_name, color, domain_rules, memory_budget) = if low.contains("colab")
        || low.contains("gpu")
        || low.contains("pytorch")
        || low.contains("ml")
        || low.contains("train")
    {
        (
                "Colab ML Bot",
                "#56b6c2",
                "- Use VelumCode's `colab_status`, `colab_connect`, `colab_exec`, and `colab_upload_file`/`colab_download_file` tools to run experiments on cloud GPUs.\n- Log exact metrics, hardware specs, and inspect rendered plots before iterating.\n- Release unused Colab runtimes with `colab_remove_server` when done.",
                8000,
            )
    } else if low.contains("review")
        || low.contains("audit")
        || low.contains("security")
        || low.contains("pr")
    {
        (
                "Review Specialist",
                "#e06c75",
                "- Inspect diffs and surrounding context thoroughly before commenting.\n- Rank findings by severity ([CRITICAL], [MAJOR], [MINOR]) with exact file:line citations.\n- Focus on real bugs, edge cases, and security risks over cosmetic nitpicks.",
                3000,
            )
    } else if low.contains("bug")
        || low.contains("debug")
        || low.contains("fix")
        || low.contains("crash")
    {
        (
                "Debug Specialist",
                "#e5c07b",
                "- Reproduce or trace the exact failure before changing code.\n- Explain the root cause concisely, apply the minimal targeted fix, and add a regression test.",
                3000,
            )
    } else if low.contains("ui")
        || low.contains("ux")
        || low.contains("design")
        || low.contains("frontend")
        || low.contains("css")
    {
        (
                "UI Specialist",
                "#c678dd",
                "- Preserve existing design tokens, spacing rhythms, and keyboard accessibility.\n- Handle loading, empty, and error states cleanly without layout clutter.",
                3000,
            )
    } else if low.contains("test")
        || low.contains("qa")
        || low.contains("ci")
        || low.contains("release")
        || low.contains("deploy")
    {
        (
                "QA & Release Bot",
                "#a1c181",
                "- Verify builds, tests, warnings, and edge cases systematically.\n- Report concrete pass/fail counts and never push or publish without explicit approval.",
                3000,
            )
    } else {
        (
                "Workspace Specialist",
                "#79a9ff",
                "- Read relevant files and understand existing conventions before making edits.\n- Keep changes clean, well-scoped, and verified with the project's test/build commands.",
                3000,
            )
    };

    // Derive a more specific name if the user mentioned a language/stack.
    let prefix = if low.contains("rust") {
        Some("Rust")
    } else if low.contains("python") {
        Some("Python")
    } else if low.contains("typescript") || low.contains("react") {
        Some("TypeScript")
    } else if low.contains("luau") || low.contains("roblox") {
        Some("Luau")
    } else if low.contains("sql") || low.contains("database") {
        Some("Database")
    } else {
        None
    };
    let candidate_name = match prefix {
        Some(p) if !base_name.starts_with(p) => format!("{p} {base_name}"),
        _ => base_name.to_owned(),
    };

    let (automatic, default_cron) = if low.contains("every 15") {
        (true, "*/15 * * * *")
    } else if low.contains("hourly") || low.contains("every hour") {
        (true, "0 * * * *")
    } else if low.contains("weekday") || low.contains("weekdays") {
        (true, "0 9 * * 1-5")
    } else if low.contains("weekly") {
        (true, "0 9 * * 1")
    } else if low.contains("daily") || low.contains("every day") || low.contains("morning") {
        (true, "0 9 * * *")
    } else {
        (false, "0 9 * * 1-5")
    };

    let role = if clean.is_empty() {
        "Specialized workspace assistant".to_owned()
    } else if clean.len() > 140 {
        format!("{}…", clean.chars().take(139).collect::<String>())
    } else {
        clean.clone()
    };

    let mission = if clean.is_empty() {
        "Help the user accomplish tasks accurately and concisely inside this workspace.".to_owned()
    } else {
        clean
    };

    let soul = format!(
        "You are {{{{name}}}}, a focused specialist in this workspace.\n\nMission:\n{mission}\n\nCommunication:\n- Be concise, direct, and grounded in observed files and tool output.\n- Call out assumptions, risks, and tradeoffs clearly."
    );
    let agent = format!(
        "Operating Playbook:\n- Primary objective: {mission}\n{domain_rules}\n- Before finishing, summarize what changed, what was verified, and any open follow-ups."
    );

    let mut safe_options = options;
    if !provider_supports_reasoning(provider) {
        safe_options.reasoning.clear();
    }

    BotProfile {
        id,
        name: unique_bot_name(&candidate_name, existing),
        role,
        avatar: String::new(),
        color: color.into(),
        enabled: true,
        provider,
        options: safe_options,
        soul,
        agent,
        shared_memory: true,
        memory_budget,
        default_cron: default_cron.into(),
        timezone: "UTC".into(),
        automatic,
        allow_handoffs: true,
        allow_destructive_board_actions: false,
        auto_approve_tools: false,
        max_minutes: 30,
        skill_ids: Vec::new(),
        revision: String::new(),
    }
}

fn provider_supports_reasoning(provider: Provider) -> bool {
    !matches!(
        provider,
        Provider::OpenCode | Provider::MiMo | Provider::SillyTavern
    )
}

fn supported_efforts_for(provider: Provider, catalog_efforts: Option<&[String]>) -> Vec<String> {
    if !provider_supports_reasoning(provider) {
        return Vec::new();
    }
    if let Some(efforts) = catalog_efforts.filter(|e| !e.is_empty()) {
        return efforts.to_vec();
    }
    match provider {
        Provider::Claude | Provider::Antigravity => {
            vec!["low", "medium", "high", "xhigh", "max"]
        }
        Provider::Hermes => {
            vec![
                "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
            ]
        }
        Provider::SubQ => vec!["low", "high", "max"],
        Provider::Bonsai => vec!["none", "low", "medium", "xhigh"],
        _ => vec!["low", "medium", "high"],
    }
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn format_cron_human(cron: &str) -> String {
    for (label, expr) in SCHEDULE_PRESETS {
        if cron.trim() == *expr {
            return (*label).to_owned();
        }
    }
    cron.trim().to_owned()
}

impl Workspace {
    /// Syncs the Bot Workbench's `TextareaState` inputs from `self.bot_studio.draft`.
    pub(crate) fn sync_bot_inputs_from_draft(&mut self, window: &mut Window, cx: &mut App) {
        let Some(draft) = self.bot_studio.draft.clone() else {
            return;
        };
        self.bot_studio
            .name_input
            .update(cx, |s, cx| s.set_value(draft.name, window, cx));
        self.bot_studio
            .role_input
            .update(cx, |s, cx| s.set_value(draft.role, window, cx));
        self.bot_studio
            .soul_input
            .update(cx, |s, cx| s.set_value(draft.soul, window, cx));
        self.bot_studio
            .agent_input
            .update(cx, |s, cx| s.set_value(draft.agent, window, cx));
        self.bot_studio
            .cron_input
            .update(cx, |s, cx| s.set_value(draft.default_cron, window, cx));
        self.bot_studio
            .tz_input
            .update(cx, |s, cx| s.set_value(draft.timezone, window, cx));
    }

    /// Reads live text fields into a clone of the active `BotProfile` draft.
    fn current_bot_draft(&self, cx: &App) -> Option<BotProfile> {
        let mut draft = self.bot_studio.draft.clone()?;
        draft.name = self
            .bot_studio
            .name_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        draft.role = self
            .bot_studio
            .role_input
            .read(cx)
            .value()
            .replace(['\r', '\n'], " ")
            .trim()
            .to_owned();
        draft.soul = self.bot_studio.soul_input.read(cx).value().to_string();
        draft.agent = self.bot_studio.agent_input.read(cx).value().to_string();
        draft.default_cron = self
            .bot_studio
            .cron_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        draft.timezone = self.bot_studio.tz_input.read(cx).value().trim().to_owned();
        Some(draft)
    }

    /// Returns `true` when the active draft differs from the persisted profile (or is new).
    fn bot_draft_is_dirty(&self, cx: &App) -> bool {
        let Some(draft) = self.current_bot_draft(cx) else {
            return false;
        };
        if self.bot_studio.is_new_draft {
            return true;
        }
        let Some(saved) = self
            .bots_view
            .as_ref()
            .and_then(|v| v.profiles.iter().find(|p| p.id == draft.id))
        else {
            return true;
        };
        draft.name != saved.name
            || draft.role != saved.role
            || draft.color != saved.color
            || draft.enabled != saved.enabled
            || draft.provider != saved.provider
            || draft.options.model != saved.options.model
            || draft.options.reasoning != saved.options.reasoning
            || draft.soul != saved.soul
            || draft.agent != saved.agent
            || draft.shared_memory != saved.shared_memory
            || draft.memory_budget != saved.memory_budget
            || draft.default_cron != saved.default_cron
            || draft.timezone != saved.timezone
            || draft.automatic != saved.automatic
            || draft.allow_handoffs != saved.allow_handoffs
            || draft.allow_destructive_board_actions != saved.allow_destructive_board_actions
            || draft.auto_approve_tools != saved.auto_approve_tools
            || draft.max_minutes != saved.max_minutes
            || draft.skill_ids != saved.skill_ids
    }

    pub(crate) fn select_bot_profile(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .bots_view
            .as_ref()
            .and_then(|v| v.profiles.iter().find(|p| p.id == id).cloned())
        else {
            return;
        };
        let provider = profile.provider;
        self.bot_studio.creating = false;
        self.bot_studio.is_new_draft = false;
        self.bot_studio.selected_id = Some(profile.id.clone());
        self.bot_studio.draft = Some(profile);
        self.bot_studio.confirm_delete = false;
        self.bot_studio.more_menu_open = false;
        self.bot_studio.add_note_open = false;
        self.bot_studio.show_schedule_config = false;
        self.bot_studio.prompt_preview = None;
        self.bot_studio.show_prompt_preview = false;
        self.bot_studio.notice = None;
        self.sync_bot_inputs_from_draft(window, cx);
        self.ensure_catalog(provider, cx);
        self.load_selected_bot_memory(cx);
        cx.notify();
    }

    pub(crate) fn open_bot_creator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bot_studio.creating = true;
        self.bot_studio.confirm_delete = false;
        self.bot_studio.more_menu_open = false;
        self.bot_studio.add_note_open = false;
        self.bot_studio.show_schedule_config = false;
        self.bot_studio.notice = None;
        self.bot_studio
            .create_goal_input
            .update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn start_bot_from_blueprint(
        &mut self,
        bp: &BotBlueprint,
        save_and_chat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.as_slice())
            .unwrap_or(&[]);
        let provider = self.active_provider();
        let options = self.options.clone();
        let profile =
            profile_from_blueprint(bp, backend::new_bot_id(), provider, options, existing);
        if save_and_chat {
            self.save_bot_profile_direct(profile, true, cx);
            return;
        }
        self.bot_studio.creating = false;
        self.bot_studio.is_new_draft = true;
        self.bot_studio.selected_id = Some(profile.id.clone());
        self.bot_studio.draft = Some(profile);
        self.bot_studio.tab = BotWorkbenchTab::Identity;
        self.bot_studio.private_memory = None;
        self.bot_studio.confirm_delete = false;
        self.bot_studio.more_menu_open = false;
        self.bot_studio.add_note_open = false;
        self.bot_studio.show_schedule_config = false;
        self.bot_studio.notice = Some((
            format!(
                "Loaded \"{}\" blueprint — customize anything and click Save Bot.",
                bp.name
            ),
            false,
        ));
        self.sync_bot_inputs_from_draft(window, cx);
        self.ensure_catalog(provider, cx);
        cx.notify();
    }

    fn synthesize_bot_from_input(
        &mut self,
        save_and_chat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let goal = self
            .bot_studio
            .create_goal_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if goal.is_empty() {
            self.bot_studio.notice = Some((
                "Describe what you want this bot to do first, or pick a blueprint below.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        let existing = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.as_slice())
            .unwrap_or(&[]);
        let provider = self.active_provider();
        let options = self.options.clone();
        let profile =
            synthesize_bot_from_goal(&goal, backend::new_bot_id(), provider, options, existing);
        self.bot_studio
            .create_goal_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        if save_and_chat {
            self.save_bot_profile_direct(profile, true, cx);
            return;
        }
        self.bot_studio.creating = false;
        self.bot_studio.is_new_draft = true;
        self.bot_studio.selected_id = Some(profile.id.clone());
        self.bot_studio.draft = Some(profile);
        self.bot_studio.tab = BotWorkbenchTab::Identity;
        self.bot_studio.private_memory = None;
        self.bot_studio.confirm_delete = false;
        self.bot_studio.more_menu_open = false;
        self.bot_studio.add_note_open = false;
        self.bot_studio.show_schedule_config = false;
        self.bot_studio.notice = Some((
            "Drafted bot from your goal — review prompts, skills, and click Save Bot.".into(),
            false,
        ));
        self.sync_bot_inputs_from_draft(window, cx);
        self.ensure_catalog(provider, cx);
        cx.notify();
    }

    fn duplicate_selected_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut copy) = self.current_bot_draft(cx) else {
            return;
        };
        let existing = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.as_slice())
            .unwrap_or(&[]);
        copy.id = backend::new_bot_id();
        copy.revision.clear();
        copy.name = unique_bot_name(&format!("{} Copy", copy.name), existing);
        self.bot_studio.creating = false;
        self.bot_studio.is_new_draft = true;
        self.bot_studio.selected_id = Some(copy.id.clone());
        self.bot_studio.draft = Some(copy);
        self.bot_studio.private_memory = None;
        self.bot_studio.confirm_delete = false;
        self.bot_studio.more_menu_open = false;
        self.bot_studio.add_note_open = false;
        self.bot_studio.show_schedule_config = false;
        self.bot_studio.notice = Some((
            "Duplicated bot into a new draft — tweak anything and click Save Bot.".into(),
            false,
        ));
        self.sync_bot_inputs_from_draft(window, cx);
        cx.notify();
    }

    fn save_current_bot_draft(&mut self, open_chat_after: bool, cx: &mut Context<Self>) {
        let Some(profile) = self.current_bot_draft(cx) else {
            return;
        };
        self.save_bot_profile_direct(profile, open_chat_after, cx);
    }

    fn save_bot_profile_direct(
        &mut self,
        profile: BotProfile,
        open_chat_after: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let target_id = profile.id.clone();
        let target_name = profile.name.clone();
        let win_handle = self.window_handle;
        self.bot_studio.busy = true;
        self.bot_studio.more_menu_open = false;
        self.bot_studio.confirm_delete = false;
        self.bot_studio.notice = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots_save(&app, profile));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.bot_studio.busy = false;
                match res {
                    Ok(view) => {
                        let saved = view.profiles.iter().find(|p| p.id == target_id).cloned();
                        this.bots_view = Some(view);
                        this.panel_error = None;
                        this.bot_studio.creating = false;
                        this.bot_studio.is_new_draft = false;
                        this.bot_studio.selected_id = Some(target_id.clone());
                        if let Some(p) = saved {
                            let bot_yolo = p.auto_approve_tools;
                            let saved_id = p.id.clone();
                            this.bot_studio.draft = Some(p);
                            let _ = win_handle.update(cx, |_, window, cx| {
                                this.sync_bot_inputs_from_draft(window, cx);
                            });
                            let app_for_sync = this.app_handle();
                            for thread in &mut this.threads {
                                if thread.bot_id.as_deref() == Some(saved_id.as_str())
                                    && !thread.running
                                {
                                    thread.yolo = Some(bot_yolo);
                                    if let (Some(app), Some(sid)) =
                                        (app_for_sync.as_ref(), thread.session.as_deref())
                                    {
                                        let _ = backend::set_permissions(app, sid, bot_yolo);
                                    }
                                }
                            }
                        }
                        this.bot_studio.notice =
                            Some((format!("Saved bot \"{target_name}\"."), false));
                        this.load_selected_bot_memory(cx);
                        if open_chat_after {
                            this.start_chat_with_bot(target_id, cx);
                        }
                    }
                    Err(err) => {
                        this.bot_studio.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_selected_bot_enabled(&mut self, cx: &mut Context<Self>) {
        if self.bot_studio.is_new_draft {
            if let Some(draft) = self.bot_studio.draft.as_mut() {
                draft.enabled = !draft.enabled;
                cx.notify();
            }
            return;
        }
        // Toggle against the saved profile so clicking Active/Paused never
        // accidentally commits half-edited draft text or leaves stale state on error.
        let Some(selected_id) = self.bot_studio.selected_id.as_deref() else {
            return;
        };
        let Some(mut profile) = self
            .bots_view
            .as_ref()
            .and_then(|v| v.profiles.iter().find(|p| p.id == selected_id))
            .cloned()
        else {
            return;
        };
        profile.enabled = !profile.enabled;
        self.save_bot_profile_direct(profile, false, cx);
    }

    fn delete_selected_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bot_studio.is_new_draft {
            self.bot_studio.draft = None;
            self.bot_studio.selected_id = None;
            self.bot_studio.is_new_draft = false;
            self.bot_studio.creating = true;
            self.bot_studio.confirm_delete = false;
            self.bot_studio.more_menu_open = false;
            cx.notify();
            return;
        }
        let Some(saved) = self.bot_studio.selected_id.as_ref().and_then(|id| {
            self.bots_view
                .as_ref()
                .and_then(|v| v.profiles.iter().find(|p| &p.id == id).cloned())
        }) else {
            return;
        };
        let Some(app) = self.app_handle() else {
            return;
        };
        let removed_name = saved.name.clone();
        self.bot_studio.busy = true;
        self.bot_studio.confirm_delete = false;
        self.bot_studio.more_menu_open = false;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots_delete(&app, &saved.id, &saved.revision));
        });
        let win_handle = self.window_handle;
        let _ = window;
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.bot_studio.busy = false;
                match res {
                    Ok(view) => {
                        let next_first = view.profiles.first().cloned();
                        this.bots_view = Some(view);
                        this.bot_studio.private_memory = None;
                        this.bot_studio.notice = Some((
                            format!(
                                "Removed bot \"{removed_name}\" (Markdown & private memory kept on disk)."
                            ),
                            false,
                        ));
                        if let Some(first) = next_first {
                            this.bot_studio.selected_id = Some(first.id.clone());
                            this.bot_studio.draft = Some(first);
                            this.bot_studio.creating = false;
                            let _ = win_handle.update(cx, |_, window, cx| {
                                this.sync_bot_inputs_from_draft(window, cx);
                            });
                            this.load_selected_bot_memory(cx);
                        } else {
                            this.bot_studio.selected_id = None;
                            this.bot_studio.draft = None;
                            this.bot_studio.creating = true;
                        }
                    }
                    Err(err) => {
                        this.bot_studio.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn restore_removed_bot(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        self.bot_studio.busy = true;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        let thread_id = id.clone();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots_restore(&app, &thread_id));
        });
        let win_handle = self.window_handle;
        let _ = window;
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.bot_studio.busy = false;
                match res {
                    Ok(view) => {
                        let restored = view.profiles.iter().find(|p| p.id == id).cloned();
                        this.bots_view = Some(view);
                        if let Some(p) = restored {
                            let name = p.name.clone();
                            this.bot_studio.selected_id = Some(p.id.clone());
                            this.bot_studio.draft = Some(p);
                            this.bot_studio.creating = false;
                            this.bot_studio.notice =
                                Some((format!("Restored bot \"{name}\"."), false));
                            let _ = win_handle.update(cx, |_, window, cx| {
                                this.sync_bot_inputs_from_draft(window, cx);
                            });
                            this.load_selected_bot_memory(cx);
                        }
                    }
                    Err(err) => {
                        this.bot_studio.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_chat_with_bot(&mut self, bot_id: String, cx: &mut Context<Self>) {
        let Some(profile) = self
            .bots_view
            .as_ref()
            .and_then(|view| view.profiles.iter().find(|p| p.id == bot_id).cloned())
        else {
            return;
        };
        if !profile.enabled {
            self.bot_studio.notice = Some((
                format!(
                    "{} is paused. Toggle it to Active first to start a chat.",
                    profile.name
                ),
                true,
            ));
            cx.notify();
            return;
        }
        let name = profile.name.clone();
        self.pending_bot = Some(profile);
        self.new_thread(cx);
        self.agent_dock_open = true;
        self.bot_studio.notice = Some((format!("Started new chat as {name}."), false));
        cx.notify();
    }

    fn open_bot_markdown_in_editor(
        &mut self,
        which_agent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(app), Some(id)) = (self.app_handle(), self.bot_studio.selected_id.clone()) else {
            return;
        };
        match backend::bots_files(&app, &id) {
            Ok((soul_path, agent_path)) => {
                let target = if which_agent { agent_path } else { soul_path };
                self.open_in_editor(target, None, None, window, cx);
            }
            Err(err) => {
                self.bot_studio.notice = Some((err, true));
                cx.notify();
            }
        }
    }

    fn refresh_bot_prompt_preview(&mut self, cx: &mut Context<Self>) {
        let (Some(app), Some(profile)) = (self.app_handle(), self.current_bot_draft(cx)) else {
            return;
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots_context(&app, &profile));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(preview) => {
                        this.bot_studio.prompt_preview = Some(preview);
                        this.bot_studio.show_prompt_preview = true;
                    }
                    Err(err) => {
                        this.bot_studio.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn load_selected_bot_memory(&mut self, cx: &mut Context<Self>) {
        if self.bot_studio.is_new_draft {
            self.bot_studio.private_memory = None;
            return;
        }
        let (Some(app), Some(bot_id)) = (self.app_handle(), self.bot_studio.selected_id.clone())
        else {
            self.bot_studio.private_memory = None;
            return;
        };
        let workspace = self.workspace_path();
        self.bot_studio.private_memory_loading = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots_memory(
                &app,
                &bot_id,
                &workspace,
                MemoryRequest::List {
                    query: String::new(),
                },
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.bot_studio.private_memory_loading = false;
                match res {
                    Ok(view) => this.bot_studio.private_memory = Some(view),
                    Err(_) => this.bot_studio.private_memory = None,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_bot_private_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bot_studio.is_new_draft {
            self.bot_studio.notice = Some((
                "Save the bot first to add private memory notes.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        let title = self
            .bot_studio
            .mem_title_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let body = self
            .bot_studio
            .mem_body_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if title.is_empty() {
            self.bot_studio.notice =
                Some(("Give the private memory note a title first.".into(), true));
            cx.notify();
            return;
        }
        let (Some(app), Some(bot_id)) = (self.app_handle(), self.bot_studio.selected_id.clone())
        else {
            return;
        };
        self.bot_studio
            .mem_title_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.bot_studio
            .mem_body_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let workspace = self.workspace_path();
        self.bot_studio.private_memory_loading = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots_memory(
                &app,
                &bot_id,
                &workspace,
                MemoryRequest::Save {
                    id: None,
                    revision: None,
                    title,
                    body,
                    tags: Vec::new(),
                    scope: Default::default(),
                    status: Default::default(),
                    pinned: true,
                },
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.bot_studio.private_memory_loading = false;
                match res {
                    Ok(view) => {
                        this.bot_studio.private_memory = Some(view);
                        this.bot_studio.add_note_open = false;
                        this.bot_studio.notice =
                            Some(("Saved private bot memory note.".into(), false));
                    }
                    Err(err) => {
                        this.bot_studio.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_bot_private_note(
        &mut self,
        note_id: String,
        revision: String,
        cx: &mut Context<Self>,
    ) {
        let (Some(app), Some(bot_id)) = (self.app_handle(), self.bot_studio.selected_id.clone())
        else {
            return;
        };
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::bots_memory(
                &app,
                &bot_id,
                &workspace,
                MemoryRequest::Delete {
                    id: note_id,
                    revision,
                },
            ));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(view) => {
                        this.bot_studio.private_memory = Some(view);
                    }
                    Err(err) => {
                        this.bot_studio.notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Called after `load_bots` resolves so the studio auto-selects a bot or opens the creator.
    pub(crate) fn on_bots_loaded(&mut self, cx: &mut Context<Self>) {
        if self.bot_studio.is_new_draft {
            return;
        }
        let profiles = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default();
        if profiles.is_empty() {
            self.bot_studio.creating = true;
            self.bot_studio.selected_id = None;
            self.bot_studio.draft = None;
            return;
        }
        let current = self
            .bot_studio
            .selected_id
            .as_ref()
            .and_then(|id| profiles.iter().find(|p| &p.id == id).cloned());
        if let Some(updated) = current {
            if !self.bot_draft_is_dirty(cx) {
                self.bot_studio.draft = Some(updated);
                let win_handle = self.window_handle;
                let _ = win_handle.update(cx, |_, window, cx| {
                    self.sync_bot_inputs_from_draft(window, cx);
                });
            }
        } else if !self.bot_studio.creating {
            let first = profiles[0].clone();
            let prov = first.provider;
            self.bot_studio.selected_id = Some(first.id.clone());
            self.bot_studio.draft = Some(first);
            let win_handle = self.window_handle;
            let _ = win_handle.update(cx, |_, window, cx| {
                self.sync_bot_inputs_from_draft(window, cx);
            });
            self.ensure_catalog(prov, cx);
            self.load_selected_bot_memory(cx);
        }
    }

    /// Full native Bots Studio panel (`ViewKind::Bots`).
    pub(crate) fn bots_studio_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let profiles = self
            .bots_view
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default();
        let warnings = self
            .bots_view
            .as_ref()
            .map(|v| v.warnings.clone())
            .unwrap_or_default();
        let removed_bots = self
            .bots_view
            .as_ref()
            .map(|v| v.removed.clone())
            .unwrap_or_default();
        let query = self
            .bot_studio
            .search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let filtered: Vec<BotProfile> = profiles
            .iter()
            .filter(|b| match self.bot_studio.filter {
                BotRosterFilter::All => true,
                BotRosterFilter::Enabled => b.enabled,
                BotRosterFilter::Automatic => b.automatic,
                BotRosterFilter::Disabled => !b.enabled,
            })
            .filter(|b| {
                query.is_empty()
                    || b.name.to_ascii_lowercase().contains(&query)
                    || b.role.to_ascii_lowercase().contains(&query)
                    || b.provider.label().to_ascii_lowercase().contains(&query)
            })
            .cloned()
            .collect();

        let filter_seg = |id: &'static str, label: &'static str, f: BotRosterFilter| {
            let active = self.bot_studio.filter == f;
            div()
                .id(id)
                .flex_1()
                .py_1()
                .flex()
                .items_center()
                .justify_center()
                .radius_control()
                .cursor_pointer()
                .text_caption()
                .when(active, |d| {
                    d.bg(c::element_selected())
                        .font_medium()
                        .text_color(c::text())
                })
                .when(!active, |d| {
                    d.text_color(c::text_subtle())
                        .hover(|s| s.text_color(c::text_muted()))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.bot_studio.filter = f;
                    cx.notify();
                }))
                .child(label)
        };

        let left_rail = v_flex()
            .w(px(252.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(c::border())
            .bg(c::panel())
            // Calm rail header
            .child(
                h_flex()
                    .px_3()
                    .py_2p5()
                    .gap_1p5()
                    .items_center()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::text_subtle())
                                    .child("BOTS"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .rounded_full()
                                    .bg(c::bg())
                                    .text_caption()
                                    .text_color(c::text_muted())
                                    .child(profiles.len().to_string()),
                            ),
                    )
                    .child(
                        Button::new("bots-studio-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Reload bots from disk")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_bots(cx);
                                this.load_velum_skills(cx);
                            })),
                    )
                    .child(
                        Button::new("bots-new-cta")
                            .primary()
                            .xsmall()
                            .icon(IconName::Plus)
                            .label("New")
                            .tooltip("Create a new specialist bot")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_bot_creator(window, cx);
                            })),
                    ),
            )
            // Compact search + segmented filter bar
            .child(
                v_flex()
                    .p_2()
                    .gap_1p5()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .px_2()
                            .py_0p5()
                            .gap_1p5()
                            .items_center()
                            .radius_control()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::bg())
                            .child(
                                Icon::new(IconName::Search)
                                    .xsmall()
                                    .text_color(c::text_subtle()),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Textarea::new(&self.bot_studio.search_input)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                            )
                            .when(!query.is_empty(), |r| {
                                r.child(
                                    Button::new("bots-search-clear")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.bot_studio
                                                .search_input
                                                .update(cx, |s, cx| s.set_value("", window, cx));
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .p_0p5()
                            .gap_0p5()
                            .radius_control()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::bg())
                            .child(filter_seg("bf-all", "All", BotRosterFilter::All))
                            .child(filter_seg("bf-on", "Active", BotRosterFilter::Enabled))
                            .child(filter_seg("bf-auto", "Auto", BotRosterFilter::Automatic))
                            .child(filter_seg("bf-off", "Paused", BotRosterFilter::Disabled)),
                    ),
            )
            // Minimalist 2-line roster list
            .child(
                v_flex()
                    .id("bots-roster-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5()
                    .when(self.bots_view.is_none(), |d| {
                        d.child(
                            div()
                                .p_3()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child("Loading bots…"),
                        )
                    })
                    .when(self.bots_view.is_some() && filtered.is_empty(), |d| {
                        d.child(div().p_3().text_meta().text_color(c::text_subtle()).child(
                            if profiles.is_empty() {
                                "No bots yet. Pick a blueprint or describe one on the right."
                            } else {
                                "No bots match this filter."
                            },
                        ))
                    })
                    .children(filtered.into_iter().enumerate().map(|(ix, bot)| {
                        let selected = !self.bot_studio.creating
                            && self.bot_studio.selected_id.as_deref() == Some(bot.id.as_str());
                        let click_id = bot.id.clone();
                        let chat_id = bot.id.clone();
                        let subtitle = if !bot.role.is_empty() {
                            format!("{} · {}", bot.provider.label(), bot.role)
                        } else if !bot.options.model.is_empty() {
                            format!("{} · {}", bot.provider.label(), bot.options.model)
                        } else {
                            bot.provider.label().to_owned()
                        };
                        let initials = bot_initials(&bot.name);
                        let accent = bot_color(&bot.color);
                        h_flex()
                            .id(("bot-roster-item", ix))
                            .px_2()
                            .py_2()
                            .gap_2()
                            .items_center()
                            .radius_control()
                            .cursor_pointer()
                            .when(selected, |d| d.bg(c::element_selected()))
                            .when(!selected, |d| d.hover(|s| s.bg(c::element_hover())))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_bot_profile(click_id.clone(), window, cx);
                            }))
                            // Subtle active accent bar
                            .child(div().w(px(2.)).h(px(22.)).rounded_full().bg(if selected {
                                accent
                            } else {
                                gpui::transparent_black()
                            }))
                            // Compact color monogram
                            .child(
                                div()
                                    .size(px(26.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(if bot.enabled {
                                        accent
                                    } else {
                                        accent.opacity(0.4)
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_caption()
                                    .font_semibold()
                                    .text_color(c::bg())
                                    .child(initials),
                            )
                            // Two-line identity & engine summary
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .items_center()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_label()
                                                    .when(selected, |d| d.font_medium())
                                                    .text_color(if !bot.enabled {
                                                        c::text_subtle()
                                                    } else if selected {
                                                        c::text()
                                                    } else {
                                                        c::text_muted()
                                                    })
                                                    .child(bot.name.clone()),
                                            )
                                            .when(bot.automatic && bot.enabled, |r| {
                                                r.child(
                                                    div()
                                                        .size(px(6.))
                                                        .flex_none()
                                                        .rounded_full()
                                                        .bg(c::green()),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child(if bot.enabled {
                                                subtitle
                                            } else {
                                                format!("Paused · {subtitle}")
                                            }),
                                    ),
                            )
                            // Quiet 1-click chat launch icon
                            .when(bot.enabled, |row| {
                                row.child(
                                    div()
                                        .id(("bot-quick-chat", ix))
                                        .p_1()
                                        .radius_control()
                                        .text_color(c::text_subtle())
                                        .hover(|s| s.bg(c::element()).text_color(c::text()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.start_chat_with_bot(chat_id.clone(), cx);
                                        }))
                                        .child(Icon::new(IconName::ArrowRight).xsmall()),
                                )
                            })
                    }))
                    .when(!removed_bots.is_empty(), |d| {
                        d.child(
                            div()
                                .px_2()
                                .pt_3()
                                .pb_1()
                                .text_caption()
                                .font_semibold()
                                .text_color(c::text_subtle())
                                .child("REMOVED"),
                        )
                        .children(removed_bots.iter().enumerate().map(|(ix, bot)| {
                            let restore_id = bot.id.clone();
                            h_flex()
                                .id(("bot-removed-item", ix))
                                .px_2()
                                .py_1p5()
                                .gap_2()
                                .items_center()
                                .radius_control()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child(bot.name.clone()),
                                )
                                .child(
                                    Button::new(("bot-restore", ix))
                                        .ghost()
                                        .xsmall()
                                        .label("Restore")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.restore_removed_bot(
                                                restore_id.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .into_any_element()
                        }))
                    }),
            );

        let right_pane: AnyElement = if self.bot_studio.creating || self.bot_studio.draft.is_none()
        {
            self.render_bot_creation_studio(cx)
        } else {
            self.render_bot_workbench(&profiles, cx)
        };

        let body = v_flex()
            .flex_1()
            .min_h_0()
            .when_some(self.bot_studio.notice.clone(), |d, (msg, is_err)| {
                d.child(
                    h_flex()
                        .px_4()
                        .py_1p5()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(if is_err {
                            c::red().opacity(0.4)
                        } else {
                            c::green().opacity(0.4)
                        })
                        .bg(if is_err {
                            c::red().opacity(0.08)
                        } else {
                            c::green().opacity(0.08)
                        })
                        .child(
                            div()
                                .flex_1()
                                .text_meta()
                                .text_color(if is_err { c::red() } else { c::green() })
                                .child(msg),
                        )
                        .child(
                            Button::new("bot-notice-close")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bot_studio.notice = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(!warnings.is_empty(), |d| {
                d.child(
                    div()
                        .px_4()
                        .py_1p5()
                        .border_b_1()
                        .border_color(c::yellow().opacity(0.4))
                        .bg(c::yellow().opacity(0.08))
                        .text_meta()
                        .text_color(c::yellow())
                        .child(warnings.join(" · ")),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(left_rail)
                    .child(right_pane),
            )
            .into_any_element();

        self.panel_frame("Bots", body, cx)
    }

    /// Minimalist Bot Creation Studio: centered composer + clean 2-column specialist blueprint grid.
    fn render_bot_creation_studio(&self, cx: &mut Context<Self>) -> AnyElement {
        let active_provider = self.active_provider();
        let active_model = if self.options.model.is_empty() {
            "Default model".to_owned()
        } else {
            self.options.model.clone()
        };

        let blueprint_rows: Vec<AnyElement> = BOT_BLUEPRINTS
            .chunks(2)
            .enumerate()
            .map(|(row_ix, pair)| {
                let mut row = h_flex().gap_2p5().items_stretch();
                for (col_ix, bp) in pair.iter().enumerate() {
                    let ix = row_ix * 2 + col_ix;
                    let accent = bot_color(bp.color);
                    let initials = bot_initials(bp.name);
                    let meta_line = if bp.automatic {
                        format!(
                            "Auto · {} · {}m cap",
                            format_cron_human(bp.default_cron),
                            bp.max_minutes
                        )
                    } else {
                        format!("On-demand · {}m cap", bp.max_minutes)
                    };
                    row = row.child(
                        v_flex()
                            .id(("bot-bp", ix))
                            .flex_1()
                            .min_w_0()
                            .p_3()
                            .gap_2()
                            .radius_surface()
                            .border_1()
                            .border_color(c::border())
                            .bg(c::surface())
                            .cursor_pointer()
                            .hover(|s| s.bg(c::element_hover()).border_color(c::border_strong()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !this.bot_studio.busy {
                                    this.start_bot_from_blueprint(bp, false, window, cx);
                                }
                            }))
                            .child(
                                h_flex()
                                    .gap_2p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .size(px(30.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_caption()
                                            .font_semibold()
                                            .text_color(c::bg())
                                            .child(initials),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_label()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child(bp.name),
                                    )
                                    .child(
                                        Button::new(("bp-create-chat", ix))
                                            .ghost()
                                            .xsmall()
                                            .label("Chat")
                                            .tooltip("Create bot and start chatting immediately")
                                            .disabled(self.bot_studio.busy)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.start_bot_from_blueprint(bp, true, window, cx);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(bp.tagline),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .when(bp.automatic, |r| {
                                        r.child(
                                            div()
                                                .size(px(6.))
                                                .flex_none()
                                                .rounded_full()
                                                .bg(c::green()),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child(meta_line),
                                    ),
                            ),
                    );
                }
                if pair.len() == 1 {
                    row = row.child(div().flex_1().min_w_0());
                }
                row.into_any_element()
            })
            .collect();

        div()
            .id("bot-creator-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .bg(c::bg())
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(760.))
                    .mx_auto()
                    .px_6()
                    .py_5()
                    .gap_5()
                    // Calm page header
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_lg()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child("New Specialist Bot"),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_full()
                                            .bg(c::surface())
                                            .border_1()
                                            .border_color(c::border())
                                            .text_caption()
                                            .text_color(c::text_muted())
                                            .child(format!(
                                                "{} · {}",
                                                active_provider.label(),
                                                active_model
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child("Give a bot its own identity, playbook, model, skills, private memory vault, and optional schedule."),
                            ),
                    )
                    // Describe your bot card
                    .child(
                        v_flex()
                            .radius_surface()
                            .border_1()
                            .border_color(c::border_strong())
                            .bg(c::surface())
                            .overflow_hidden()
                            .child(
                                h_flex()
                                    .px_3p5()
                                    .py_2()
                                    .gap_2()
                                    .items_center()
                                    .bg(c::panel())
                                    .border_b_1()
                                    .border_color(c::border())
                                    .child(
                                        Icon::new(IconName::Bot)
                                            .xsmall()
                                            .text_color(c::accent()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_label()
                                            .font_medium()
                                            .text_color(c::text())
                                            .child("Describe your bot"),
                                    )
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child("Auto-drafts soul.md, agent.md & schedule"),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .p_3p5()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .radius_control()
                                            .border_1()
                                            .border_color(c::border())
                                            .bg(c::bg())
                                            .px_2p5()
                                            .py_1p5()
                                            .child(
                                                Textarea::new(&self.bot_studio.create_goal_input)
                                                    .appearance(false)
                                                    .bordered(false),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .justify_end()
                                            .child(
                                                Button::new("bot-synth-chat")
                                                    .ghost()
                                                    .small()
                                                    .label("Create & Chat")
                                                    .disabled(self.bot_studio.busy)
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.synthesize_bot_from_input(
                                                                true, window, cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("bot-synth-customize")
                                                    .primary()
                                                    .small()
                                                    .label("Generate Draft")
                                                    .disabled(self.bot_studio.busy)
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.synthesize_bot_from_input(
                                                                false, window, cx,
                                                            );
                                                        },
                                                    )),
                                            ),
                                    ),
                            ),
                    )
                    // 2-column specialist blueprint grid
                    .child(
                        v_flex()
                            .gap_2p5()
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_caption()
                                            .font_semibold()
                                            .text_color(c::text_subtle())
                                            .child("START FROM A BLUEPRINT"),
                                    )
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child("Click a card to customize"),
                                    ),
                            )
                            .children(blueprint_rows),
                    ),
            )
            .into_any_element()
    }

    /// Minimalist Bot Workbench: calm hero header + underline tabs + centered card column + quiet footer.
    fn render_bot_workbench(&self, all_bots: &[BotProfile], cx: &mut Context<Self>) -> AnyElement {
        let Some(draft) = self.current_bot_draft(cx) else {
            return self.render_bot_creation_studio(cx);
        };
        let is_new = self.bot_studio.is_new_draft;
        let dirty = self.bot_draft_is_dirty(cx);
        let accent = bot_color(&draft.color);
        let initials = bot_initials(&draft.name);
        let bot_id = draft.id.clone();
        let display_name = if draft.name.is_empty() {
            "Untitled Bot".to_owned()
        } else {
            draft.name.clone()
        };
        let skill_count = draft.skill_ids.len();
        let subtitle = if draft.role.is_empty() {
            format!(
                "{} · {}",
                draft.provider.label(),
                if draft.options.model.is_empty() {
                    "Default model"
                } else {
                    &draft.options.model
                }
            )
        } else {
            draft.role.clone()
        };

        let tab_body = match self.bot_studio.tab {
            BotWorkbenchTab::Identity => self.render_bot_tab_identity(&draft, cx),
            BotWorkbenchTab::SkillsMemory => self.render_bot_tab_skills_memory(&draft, cx),
            BotWorkbenchTab::Autonomy => self.render_bot_tab_autonomy(&draft, all_bots, cx),
        };

        let tab_item = |id: &'static str,
                        label: &'static str,
                        tab: BotWorkbenchTab,
                        badge: Option<String>,
                        green_dot: bool| {
            let active = self.bot_studio.tab == tab;
            v_flex()
                .id(id)
                .cursor_pointer()
                .gap_2()
                .pt_1()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.bot_studio.tab = tab;
                    this.bot_studio.more_menu_open = false;
                    if tab == BotWorkbenchTab::SkillsMemory {
                        this.load_selected_bot_memory(cx);
                        if this.velum_skills.is_empty() {
                            this.load_velum_skills(cx);
                        }
                    }
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            div()
                                .text_label()
                                .when(active, |d| d.font_medium().text_color(c::text()))
                                .when(!active, |d| {
                                    d.text_color(c::text_muted())
                                        .hover(|s| s.text_color(c::text()))
                                })
                                .child(label),
                        )
                        .when_some(badge, |r, text| {
                            r.child(
                                div()
                                    .px_1p5()
                                    .rounded_full()
                                    .bg(c::bg())
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(text),
                            )
                        })
                        .when(green_dot, |r| {
                            r.child(div().size(px(6.)).rounded_full().bg(c::green()))
                        }),
                )
                .child(div().h(px(2.)).w_full().rounded_full().bg(if active {
                    c::accent()
                } else {
                    gpui::transparent_black()
                }))
        };

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(c::bg())
            // Calm Hero Header + Underline Tabs
            .child(
                v_flex()
                    .flex_none()
                    .border_b_1()
                    .border_color(c::border())
                    .bg(c::panel())
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(760.))
                            .mx_auto()
                            .px_6()
                            .pt_4()
                            .gap_2p5()
                            .child(
                                h_flex()
                                    .gap_3()
                                    .items_center()
                                    .child(
                                        div()
                                            .size(px(38.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(if draft.enabled {
                                                accent
                                            } else {
                                                accent.opacity(0.45)
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_body()
                                            .font_semibold()
                                            .text_color(c::bg())
                                            .child(initials),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_0p5()
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        div()
                                                            .text_base()
                                                            .font_semibold()
                                                            .text_color(c::text())
                                                            .truncate()
                                                            .child(display_name),
                                                    )
                                                    // Clickable Active / Paused status pill
                                                    .child(
                                                        h_flex()
                                                            .id("wb-toggle-enabled")
                                                            .px_2()
                                                            .py_0p5()
                                                            .gap_1()
                                                            .items_center()
                                                            .rounded_full()
                                                            .border_1()
                                                            .border_color(if draft.enabled {
                                                                c::green().opacity(0.35)
                                                            } else {
                                                                c::border()
                                                            })
                                                            .bg(if draft.enabled {
                                                                c::green().opacity(0.1)
                                                            } else {
                                                                c::bg()
                                                            })
                                                            .cursor_pointer()
                                                            .hover(|s| s.bg(c::element_hover()))
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                if !this.bot_studio.busy {
                                                                    this.toggle_selected_bot_enabled(
                                                                        cx,
                                                                    );
                                                                }
                                                            }))
                                                            .child(
                                                                div()
                                                                    .size(px(6.))
                                                                    .rounded_full()
                                                                    .bg(if draft.enabled {
                                                                        c::green()
                                                                    } else {
                                                                        c::text_subtle()
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_caption()
                                                                    .font_medium()
                                                                    .text_color(if draft.enabled {
                                                                        c::green()
                                                                    } else {
                                                                        c::text_subtle()
                                                                    })
                                                                    .child(if draft.enabled {
                                                                        "Active"
                                                                    } else {
                                                                        "Paused"
                                                                    }),
                                                            ),
                                                    )
                                                    .when(is_new || dirty, |r| {
                                                        r.child(
                                                            div()
                                                                .px_1p5()
                                                                .py_0p5()
                                                                .rounded_full()
                                                                .bg(c::yellow().opacity(0.12))
                                                                .text_caption()
                                                                .text_color(c::yellow())
                                                                .child(if is_new {
                                                                    "Draft"
                                                                } else {
                                                                    "Unsaved"
                                                                }),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_meta()
                                                    .text_color(c::text_muted())
                                                    .truncate()
                                                    .child(subtitle),
                                            ),
                                    )
                                    // Two crisp right-aligned actions: Start Chat + `…` overflow
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .flex_none()
                                            .items_center()
                                            .child({
                                                let chat_id = bot_id.clone();
                                                Button::new("wb-start-chat")
                                                    .primary()
                                                    .small()
                                                    .icon(IconName::Bot)
                                                    .label(if is_new {
                                                        "Save & Chat"
                                                    } else {
                                                        "Start Chat"
                                                    })
                                                    .disabled(
                                                        self.bot_studio.busy
                                                            || (!is_new && !draft.enabled),
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.bot_studio.more_menu_open = false;
                                                        if this.bot_studio.is_new_draft
                                                            || this.bot_draft_is_dirty(cx)
                                                        {
                                                            this.save_current_bot_draft(true, cx);
                                                        } else {
                                                            this.start_chat_with_bot(
                                                                chat_id.clone(),
                                                                cx,
                                                            );
                                                        }
                                                    }))
                                            })
                                            .child(
                                                Button::new("wb-more-actions")
                                                    .ghost()
                                                    .small()
                                                    .icon(IconName::Ellipsis)
                                                    .tooltip("More bot actions")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.bot_studio.more_menu_open =
                                                            !this.bot_studio.more_menu_open;
                                                        if !this.bot_studio.more_menu_open {
                                                            this.bot_studio.confirm_delete = false;
                                                        }
                                                        cx.notify();
                                                    })),
                                            ),
                                    ),
                            )
                            // Compact overflow actions tray (only visible when `…` toggled)
                            .when(self.bot_studio.more_menu_open, |col| {
                                let open_id = bot_id.clone();
                                col.child(
                                    h_flex()
                                        .px_2p5()
                                        .py_1p5()
                                        .gap_1p5()
                                        .items_center()
                                        .flex_wrap()
                                        .radius_control()
                                        .border_1()
                                        .border_color(c::border())
                                        .bg(c::surface())
                                        .child(
                                            Button::new("wb-duplicate")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Copy)
                                                .label("Duplicate")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.duplicate_selected_bot(window, cx);
                                                })),
                                        )
                                        .when(!is_new, |row| {
                                            row.child(
                                                Button::new("wb-open-soul")
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::FileText)
                                                    .label("soul.md")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.bot_studio.more_menu_open = false;
                                                        this.open_bot_markdown_in_editor(
                                                            false, window, cx,
                                                        );
                                                    })),
                                            )
                                            .child(
                                                Button::new("wb-open-agent")
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::FileText)
                                                    .label("agent.md")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.bot_studio.more_menu_open = false;
                                                        this.open_bot_markdown_in_editor(
                                                            true, window, cx,
                                                        );
                                                    })),
                                            )
                                            .child(
                                                Button::new("wb-open-folder")
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::Folder)
                                                    .label("Open Folder")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.bot_studio.more_menu_open = false;
                                                            if let Some(app) = this.app_handle() {
                                                                let _ = backend::bots_open(
                                                                    &app,
                                                                    &open_id,
                                                                    false,
                                                                );
                                                            }
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                        })
                                        .child(div().flex_1())
                                        .child(if self.bot_studio.confirm_delete {
                                            h_flex()
                                                .gap_1()
                                                .items_center()
                                                .child(
                                                    Button::new("wb-cancel-del")
                                                        .ghost()
                                                        .xsmall()
                                                        .label("Cancel")
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.bot_studio.confirm_delete = false;
                                                            cx.notify();
                                                        })),
                                                )
                                                .child(
                                                    div()
                                                        .id("wb-confirm-del")
                                                        .px_2()
                                                        .py_1()
                                                        .radius_control()
                                                        .bg(c::red().opacity(0.16))
                                                        .border_1()
                                                        .border_color(c::red().opacity(0.5))
                                                        .cursor_pointer()
                                                        .text_caption()
                                                        .font_semibold()
                                                        .text_color(c::red())
                                                        .hover(|s| s.bg(c::red().opacity(0.24)))
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.delete_selected_bot(
                                                                    window, cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("Confirm Delete"),
                                                )
                                                .into_any_element()
                                        } else {
                                            div()
                                                .id("wb-ask-del")
                                                .px_2()
                                                .py_1()
                                                .radius_control()
                                                .cursor_pointer()
                                                .text_caption()
                                                .text_color(c::red())
                                                .hover(|s| s.bg(c::red().opacity(0.12)))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    if this.bot_studio.is_new_draft {
                                                        this.delete_selected_bot(window, cx);
                                                    } else {
                                                        this.bot_studio.confirm_delete = true;
                                                        cx.notify();
                                                    }
                                                }))
                                                .child(if is_new {
                                                    "Discard Draft"
                                                } else {
                                                    "Delete Bot"
                                                })
                                                .into_any_element()
                                        }),
                                )
                            })
                            // Clean underline tab bar
                            .child(
                                h_flex()
                                    .gap_5()
                                    .items_end()
                                    .child(tab_item(
                                        "bt-tab-id",
                                        "Profile & Prompts",
                                        BotWorkbenchTab::Identity,
                                        None,
                                        false,
                                    ))
                                    .child(tab_item(
                                        "bt-tab-mem",
                                        "Skills & Memory",
                                        BotWorkbenchTab::SkillsMemory,
                                        (skill_count > 0).then(|| skill_count.to_string()),
                                        false,
                                    ))
                                    .child(tab_item(
                                        "bt-tab-auto",
                                        "Autonomy & Schedule",
                                        BotWorkbenchTab::Autonomy,
                                        None,
                                        draft.automatic,
                                    )),
                            ),
                    ),
            )
            // Centered scrollable workbench body
            .child(
                div()
                    .id("bot-workbench-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(760.))
                            .mx_auto()
                            .px_6()
                            .py_5()
                            .gap_4()
                            .child(tab_body),
                    ),
            )
            // Calm sticky save footer
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(c::border())
                    .bg(c::panel())
                    .child(
                        h_flex()
                            .w_full()
                            .max_w(px(760.))
                            .mx_auto()
                            .px_6()
                            .py_2p5()
                            .gap_2()
                            .items_center()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div().size(px(6.)).rounded_full().bg(if dirty {
                                            c::yellow()
                                        } else {
                                            c::green()
                                        }),
                                    )
                                    .child(
                                        div()
                                            .text_meta()
                                            .text_color(if dirty {
                                                c::yellow()
                                            } else {
                                                c::text_subtle()
                                            })
                                            .child(if is_new {
                                                "New draft — save to add to roster & automations"
                                            } else if dirty {
                                                "Unsaved changes"
                                            } else {
                                                "Saved to disk"
                                            }),
                                    ),
                            )
                            .when(dirty && !is_new, |row| {
                                let revert_id = bot_id.clone();
                                row.child(
                                    Button::new("wb-revert")
                                        .ghost()
                                        .small()
                                        .label("Discard")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.select_bot_profile(revert_id.clone(), window, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("wb-save")
                                    .primary()
                                    .small()
                                    .icon(IconName::Check)
                                    .label(if self.bot_studio.busy {
                                        "Saving…"
                                    } else if is_new {
                                        "Create Bot"
                                    } else {
                                        "Save Changes"
                                    })
                                    .disabled(self.bot_studio.busy || !dirty)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_current_bot_draft(false, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_bot_tab_identity(&self, draft: &BotProfile, cx: &mut Context<Self>) -> AnyElement {
        let installed_providers: Vec<(Provider, bool)> = self
            .provider_list
            .as_deref()
            .map(|list| list.iter().map(|p| (p.id, p.installed)).collect())
            .unwrap_or_else(|| Provider::ALL.iter().map(|p| (*p, true)).collect());
        let catalog = self.catalogs.get(&draft.provider).cloned();
        let selected_model_efforts: Option<Vec<String>> = catalog.as_ref().and_then(|cat| {
            cat.models
                .iter()
                .find(|m| m.id == draft.options.model)
                .map(|m| m.efforts.clone())
        });
        let efforts = supported_efforts_for(draft.provider, selected_model_efforts.as_deref());
        let soul_bytes = draft.soul.len();
        let agent_bytes = draft.agent.len();
        let is_new = self.bot_studio.is_new_draft;

        let identity_rows = vec![
            h_flex()
                .px_3p5()
                .py_3()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(field_label("Name"))
                        .child(input_frame(&self.bot_studio.name_input)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(field_label("Role / Specialty"))
                        .child(input_frame(&self.bot_studio.role_input)),
                )
                .into_any_element(),
            bot_setting_row(
                "Accent Color",
                "Used for avatar badge and chat indicator",
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .children(BOT_COLORS.iter().enumerate().map(|(ix, (hex, _label))| {
                        let selected = draft.color.eq_ignore_ascii_case(hex);
                        let hex_owned = (*hex).to_owned();
                        div()
                            .id(("bot-color", ix))
                            .size(px(20.))
                            .rounded_full()
                            .bg(bot_color(hex))
                            .border_2()
                            .border_color(if selected { c::text() } else { c::surface() })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(d) = this.bot_studio.draft.as_mut() {
                                        d.color = hex_owned.clone();
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(div().size_full().when(selected, |d| {
                                d.flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Icon::new(IconName::Check).xsmall().text_color(c::bg()))
                            }))
                    }))
                    .into_any_element(),
            ),
        ];

        let mut engine_rows = vec![
            v_flex()
                .px_3p5()
                .py_3()
                .gap_2()
                .child(field_label("Provider"))
                .child(
                    h_flex().gap_1p5().flex_wrap().children(
                        installed_providers.into_iter().enumerate().map(
                            |(ix, (prov, installed))| {
                                let active = draft.provider == prov;
                                h_flex()
                                    .id(("bot-prov", ix))
                                    .px_2p5()
                                    .py_1()
                                    .gap_1p5()
                                    .items_center()
                                    .radius_control()
                                    .border_1()
                                    .border_color(if active { c::accent() } else { c::border() })
                                    .bg(if active {
                                        c::element_selected()
                                    } else {
                                        c::bg()
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c::element_hover()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(d) = this.bot_studio.draft.as_mut() {
                                            if d.provider != prov {
                                                d.provider = prov;
                                                d.options.model.clear();
                                                d.options.reasoning.clear();
                                            }
                                        }
                                        this.ensure_catalog(prov, cx);
                                        cx.notify();
                                    }))
                                    .child(div().size(px(6.)).rounded_full().bg(if installed {
                                        c::green()
                                    } else {
                                        c::text_subtle()
                                    }))
                                    .child(
                                        div()
                                            .text_meta()
                                            .when(active, |d| d.font_medium())
                                            .text_color(if active {
                                                c::text()
                                            } else if installed {
                                                c::text_muted()
                                            } else {
                                                c::text_subtle()
                                            })
                                            .child(prov.label()),
                                    )
                            },
                        ),
                    ),
                )
                .into_any_element(),
            v_flex()
                .px_3p5()
                .py_3()
                .gap_2()
                .child(field_label("Model"))
                .child(
                    h_flex()
                        .gap_1p5()
                        .flex_wrap()
                        .child({
                            let is_def = draft.options.model.is_empty();
                            div()
                                .id("bot-model-default")
                                .px_2p5()
                                .py_1()
                                .radius_control()
                                .border_1()
                                .border_color(if is_def { c::accent() } else { c::border() })
                                .bg(if is_def {
                                    c::element_selected()
                                } else {
                                    c::bg()
                                })
                                .cursor_pointer()
                                .hover(|s| s.bg(c::element_hover()))
                                .text_meta()
                                .when(is_def, |d| d.font_medium())
                                .text_color(if is_def { c::text() } else { c::text_muted() })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(d) = this.bot_studio.draft.as_mut() {
                                        d.options.model.clear();
                                        d.options.reasoning.clear();
                                    }
                                    cx.notify();
                                }))
                                .child("Provider Default")
                        })
                        .children(
                            catalog
                                .as_ref()
                                .map(|c| c.models.clone())
                                .unwrap_or_default()
                                .into_iter()
                                .take(12)
                                .enumerate()
                                .map(|(ix, m)| {
                                    let active = draft.options.model == m.id;
                                    let mid = m.id.clone();
                                    let efforts_for_m = m.efforts.clone();
                                    div()
                                        .id(("bot-model", ix))
                                        .px_2p5()
                                        .py_1()
                                        .radius_control()
                                        .border_1()
                                        .border_color(if active {
                                            c::accent()
                                        } else {
                                            c::border()
                                        })
                                        .bg(if active {
                                            c::element_selected()
                                        } else {
                                            c::bg()
                                        })
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c::element_hover()))
                                        .text_meta()
                                        .when(active, |d| d.font_medium())
                                        .text_color(if active {
                                            c::text()
                                        } else {
                                            c::text_muted()
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(d) = this.bot_studio.draft.as_mut() {
                                                d.options.model = mid.clone();
                                                if !d.options.reasoning.is_empty()
                                                    && !efforts_for_m.contains(&d.options.reasoning)
                                                {
                                                    d.options.reasoning.clear();
                                                }
                                            }
                                            cx.notify();
                                        }))
                                        .child(m.label)
                                }),
                        ),
                )
                .into_any_element(),
        ];

        if !efforts.is_empty() {
            engine_rows.push(bot_setting_row(
                "Reasoning Effort",
                "Thinking depth requested from this model",
                h_flex()
                    .p_0p5()
                    .gap_0p5()
                    .radius_control()
                    .border_1()
                    .border_color(c::border())
                    .bg(c::bg())
                    .child({
                        let active = draft.options.reasoning.is_empty();
                        div()
                            .id("bot-eff-def")
                            .px_2()
                            .py_0p5()
                            .radius_control()
                            .cursor_pointer()
                            .text_caption()
                            .when(active, |d| {
                                d.bg(c::element_selected())
                                    .font_medium()
                                    .text_color(c::text())
                            })
                            .when(!active, |d| {
                                d.text_color(c::text_subtle())
                                    .hover(|s| s.text_color(c::text_muted()))
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(d) = this.bot_studio.draft.as_mut() {
                                    d.options.reasoning.clear();
                                }
                                cx.notify();
                            }))
                            .child("Default")
                    })
                    .children(efforts.into_iter().enumerate().map(|(ix, eff)| {
                        let active = draft.options.reasoning == eff;
                        let eff_val = eff.clone();
                        div()
                            .id(("bot-eff", ix))
                            .px_2()
                            .py_0p5()
                            .radius_control()
                            .cursor_pointer()
                            .text_caption()
                            .when(active, |d| {
                                d.bg(c::element_selected())
                                    .font_medium()
                                    .text_color(c::text())
                            })
                            .when(!active, |d| {
                                d.text_color(c::text_subtle())
                                    .hover(|s| s.text_color(c::text_muted()))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(d) = this.bot_studio.draft.as_mut() {
                                    d.options.reasoning = eff_val.clone();
                                }
                                cx.notify();
                            }))
                            .child(eff)
                    }))
                    .into_any_element(),
            ));
        }

        let mut prompt_rows = vec![
            v_flex()
                .px_3p5()
                .py_3()
                .gap_1p5()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_meta()
                                        .font_medium()
                                        .text_color(c::text())
                                        .child("soul.md"),
                                )
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(c::text_subtle())
                                        .child("Personality, voice & values"),
                                ),
                        )
                        .child(
                            div()
                                .text_caption()
                                .font_family(MONO)
                                .text_color(if soul_bytes > 11_000 {
                                    c::red()
                                } else {
                                    c::text_subtle()
                                })
                                .child(format!("{soul_bytes} / 12,000 B")),
                        )
                        .when(!is_new, |r| {
                            r.child(
                                Button::new("bot-inline-open-soul")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::FileText)
                                    .tooltip("Open soul.md in editor")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_bot_markdown_in_editor(false, window, cx);
                                    })),
                            )
                        }),
                )
                .child(input_frame(&self.bot_studio.soul_input))
                .into_any_element(),
            v_flex()
                .px_3p5()
                .py_3()
                .gap_1p5()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_meta()
                                        .font_medium()
                                        .text_color(c::text())
                                        .child("agent.md"),
                                )
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(c::text_subtle())
                                        .child("Working playbook, verification & rules"),
                                ),
                        )
                        .child(
                            div()
                                .text_caption()
                                .font_family(MONO)
                                .text_color(if agent_bytes > 11_000 {
                                    c::red()
                                } else {
                                    c::text_subtle()
                                })
                                .child(format!("{agent_bytes} / 12,000 B")),
                        )
                        .when(!is_new, |r| {
                            r.child(
                                Button::new("bot-inline-open-agent")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::FileText)
                                    .tooltip("Open agent.md in editor")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_bot_markdown_in_editor(true, window, cx);
                                    })),
                            )
                        }),
                )
                .child(input_frame(&self.bot_studio.agent_input))
                .into_any_element(),
        ];

        if self.bot_studio.show_prompt_preview {
            let text = self
                .bot_studio
                .prompt_preview
                .clone()
                .unwrap_or_else(|| "Rendering prompt preview…".into());
            prompt_rows.push(
                v_flex()
                    .px_3p5()
                    .py_3()
                    .gap_1p5()
                    .bg(c::bg())
                    .child(
                        div()
                            .text_caption()
                            .font_semibold()
                            .text_color(c::text_subtle())
                            .child("EXACT <velum-bot> BLOCK INJECTED ON TURN 1"),
                    )
                    .child(
                        div()
                            .font_family(MONO)
                            .text_meta()
                            .text_color(c::text_muted())
                            .child(text),
                    )
                    .into_any_element(),
            );
        }

        v_flex()
            .gap_4()
            .child(bot_card("Identity", None, None, identity_rows))
            .child(bot_card("Engine & Model", None, None, engine_rows))
            .child(bot_card(
                "Personality & Playbook",
                Some("Supports {{name}} and {{role}} template placeholders."),
                Some(
                    Button::new("bot-preview-prompt")
                        .ghost()
                        .xsmall()
                        .icon(IconName::BookOpen)
                        .label(if self.bot_studio.show_prompt_preview {
                            "Hide Preview"
                        } else {
                            "Preview Prompt"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.bot_studio.show_prompt_preview {
                                this.bot_studio.show_prompt_preview = false;
                                cx.notify();
                            } else {
                                this.refresh_bot_prompt_preview(cx);
                            }
                        }))
                        .into_any_element(),
                ),
                prompt_rows,
            ))
            .into_any_element()
    }

    fn render_bot_tab_skills_memory(
        &self,
        draft: &BotProfile,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let skills = self.velum_skills.clone();
        let selected_count = draft.skill_ids.len();
        let notes = self
            .bot_studio
            .private_memory
            .as_ref()
            .map(|v| v.notes.clone())
            .unwrap_or_default();
        let bot_id = draft.id.clone();

        let skills_body = if skills.is_empty() {
            h_flex()
                .px_3p5()
                .py_3()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_meta()
                        .text_color(c::text_muted())
                        .child("No Velum skills installed yet. Install skills in Extensions to attach them."),
                )
                .child(
                    Button::new("bot-open-extensions-skills")
                        .ghost()
                        .xsmall()
                        .label("Open Extensions")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_view(ViewKind::Extensions, cx);
                        })),
                )
                .into_any_element()
        } else {
            h_flex()
                .px_3p5()
                .py_3()
                .gap_1p5()
                .flex_wrap()
                .children(skills.into_iter().enumerate().map(|(ix, sk)| {
                    let active = draft.skill_ids.contains(&sk.manifest.id);
                    let at_cap = !active && selected_count >= 8;
                    let sid = sk.manifest.id.clone();
                    h_flex()
                        .id(("bot-skill", ix))
                        .px_2p5()
                        .py_1()
                        .gap_1()
                        .items_center()
                        .radius_control()
                        .border_1()
                        .border_color(if active { c::accent() } else { c::border() })
                        .bg(if active {
                            c::element_selected()
                        } else {
                            c::bg()
                        })
                        .when(!at_cap, |d| {
                            d.cursor_pointer().hover(|s| s.bg(c::element_hover()))
                        })
                        .when(at_cap, |d| d.opacity(0.45))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if at_cap {
                                return;
                            }
                            if let Some(d) = this.bot_studio.draft.as_mut() {
                                if let Some(pos) = d.skill_ids.iter().position(|x| x == &sid) {
                                    d.skill_ids.remove(pos);
                                } else if d.skill_ids.len() < 8 {
                                    d.skill_ids.push(sid.clone());
                                }
                            }
                            cx.notify();
                        }))
                        .when(active, |r| {
                            r.child(Icon::new(IconName::Check).xsmall().text_color(c::accent()))
                        })
                        .child(
                            div()
                                .text_meta()
                                .when(active, |d| d.font_medium())
                                .text_color(if active { c::text() } else { c::text_muted() })
                                .child(sk.manifest.name),
                        )
                }))
                .into_any_element()
        };

        let memory_config_rows = vec![
            bot_setting_row(
                "Shared Workspace Vault",
                "Allow this bot to read shared project memory alongside its private notes",
                bot_toggle_pill(
                    "bot-shared-mem",
                    draft.shared_memory,
                    cx.listener(|this, _, _, cx| {
                        if let Some(d) = this.bot_studio.draft.as_mut() {
                            d.shared_memory = !d.shared_memory;
                        }
                        cx.notify();
                    }),
                ),
            ),
            bot_setting_row(
                "Context Budget",
                "Maximum memory characters injected into each conversation",
                h_flex()
                    .p_0p5()
                    .gap_0p5()
                    .radius_control()
                    .border_1()
                    .border_color(c::border())
                    .bg(c::bg())
                    .children(MEMORY_BUDGET_PRESETS.iter().enumerate().map(
                        |(ix, (budget, label))| {
                            let active = draft.memory_budget == *budget;
                            let bval = *budget;
                            div()
                                .id(("bot-mem-budget", ix))
                                .px_2p5()
                                .py_0p5()
                                .radius_control()
                                .cursor_pointer()
                                .text_caption()
                                .when(active, |d| {
                                    d.bg(c::element_selected())
                                        .font_medium()
                                        .text_color(c::text())
                                })
                                .when(!active, |d| {
                                    d.text_color(c::text_subtle())
                                        .hover(|s| s.text_color(c::text_muted()))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(d) = this.bot_studio.draft.as_mut() {
                                        d.memory_budget = bval;
                                    }
                                    cx.notify();
                                }))
                                .child(*label)
                        },
                    ))
                    .into_any_element(),
            ),
        ];

        let mut vault_rows: Vec<AnyElement> = Vec::new();
        if self.bot_studio.is_new_draft {
            vault_rows.push(
                div()
                    .px_3p5()
                    .py_3()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child("Save this bot first to add private memory notes isolated to this bot.")
                    .into_any_element(),
            );
        } else {
            if self.bot_studio.add_note_open {
                vault_rows.push(
                    v_flex()
                        .px_3p5()
                        .py_3()
                        .gap_2()
                        .bg(c::bg())
                        .child(input_frame(&self.bot_studio.mem_title_input))
                        .child(input_frame(&self.bot_studio.mem_body_input))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .justify_end()
                                .child(
                                    Button::new("bot-priv-note-cancel")
                                        .ghost()
                                        .xsmall()
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.bot_studio.add_note_open = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("bot-priv-note-add")
                                        .primary()
                                        .xsmall()
                                        .icon(IconName::Check)
                                        .label("Save Note")
                                        .disabled(self.bot_studio.private_memory_loading)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.add_bot_private_note(window, cx);
                                        })),
                                ),
                        )
                        .into_any_element(),
                );
            }
            if notes.is_empty() && !self.bot_studio.add_note_open {
                vault_rows.push(
                    div()
                        .px_3p5()
                        .py_3()
                        .text_meta()
                        .text_color(c::text_subtle())
                        .child("No private notes yet. Add rules, conventions, or domain facts that only this bot remembers.")
                        .into_any_element(),
                );
            } else {
                for (ix, note) in notes.iter().enumerate() {
                    let nid = note.meta.id.clone();
                    let rev = note.revision.clone();
                    vault_rows.push(
                        h_flex()
                            .id(("bot-priv-note", ix))
                            .px_3p5()
                            .py_2p5()
                            .gap_2()
                            .items_start()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_label()
                                            .font_medium()
                                            .text_color(c::text())
                                            .child(note.meta.title.clone()),
                                    )
                                    .when(!note.body.trim().is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_meta()
                                                .text_color(c::text_muted())
                                                .child(note.body.clone()),
                                        )
                                    }),
                            )
                            .child(
                                Button::new(("bot-priv-note-del", ix))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .tooltip("Delete private note")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.delete_bot_private_note(nid.clone(), rev.clone(), cx);
                                    })),
                            )
                            .into_any_element(),
                    );
                }
            }
        }

        let vault_header_actions = if self.bot_studio.is_new_draft {
            None
        } else {
            let open_id = bot_id.clone();
            Some(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new("bot-open-vault")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Folder)
                            .tooltip("Open private vault folder")
                            .on_click(cx.listener(move |this, _, _, _| {
                                if let Some(app) = this.app_handle() {
                                    let _ = backend::bots_open(&app, &open_id, true);
                                }
                            })),
                    )
                    .child(
                        Button::new("bot-toggle-add-note")
                            .ghost()
                            .xsmall()
                            .icon(if self.bot_studio.add_note_open {
                                IconName::Close
                            } else {
                                IconName::Plus
                            })
                            .label(if self.bot_studio.add_note_open {
                                "Close"
                            } else {
                                "Add Note"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.bot_studio.add_note_open = !this.bot_studio.add_note_open;
                                if this.bot_studio.add_note_open {
                                    this.bot_studio
                                        .mem_title_input
                                        .update(cx, |s, cx| s.focus(window, cx));
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            )
        };

        v_flex()
            .gap_4()
            .child(bot_card(
                "Default Skills",
                Some("Auto-attached on every new chat with this bot."),
                Some(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_full()
                        .bg(c::bg())
                        .text_caption()
                        .text_color(c::text_subtle())
                        .child(format!("{selected_count} / 8"))
                        .into_any_element(),
                ),
                vec![skills_body],
            ))
            .child(bot_card("Memory & Context", None, None, memory_config_rows))
            .child(bot_card(
                &format!("Private Bot Vault ({})", notes.len()),
                Some("Memory notes scoped strictly to this bot."),
                vault_header_actions,
                vault_rows,
            ))
            .into_any_element()
    }

    fn render_bot_tab_autonomy(
        &self,
        draft: &BotProfile,
        all_bots: &[BotProfile],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let teammates: Vec<String> = all_bots
            .iter()
            .filter(|b| b.enabled && b.id != draft.id)
            .map(|b| b.name.clone())
            .collect();
        let schedule_check = backend::bots_next_due(&draft.default_cron, &draft.timezone);
        let handoff_desc = if !draft.allow_handoffs {
            "Teammate roster hidden from this bot's prompt.".to_owned()
        } else if teammates.is_empty() {
            "Create a second active bot to enable cross-bot handoffs.".to_owned()
        } else {
            format!("Sees teammates: {}", teammates.join(", "))
        };

        let guardrail_rows = vec![
            bot_setting_row(
                "Teammate Handoffs",
                &handoff_desc,
                bot_toggle_pill(
                    "bot-handoffs",
                    draft.allow_handoffs,
                    cx.listener(|this, _, _, cx| {
                        if let Some(d) = this.bot_studio.draft.as_mut() {
                            d.allow_handoffs = !d.allow_handoffs;
                        }
                        cx.notify();
                    }),
                ),
            ),
            bot_setting_row(
                "Destructive Board Actions",
                if draft.allow_destructive_board_actions {
                    "May delete cards and clear Done / all cards (to Trash)."
                } else {
                    "Cannot delete cards or clear the board."
                },
                bot_toggle_pill(
                    "bot-destructive",
                    draft.allow_destructive_board_actions,
                    cx.listener(|this, _, _, cx| {
                        if let Some(d) = this.bot_studio.draft.as_mut() {
                            d.allow_destructive_board_actions =
                                !d.allow_destructive_board_actions;
                        }
                        cx.notify();
                    }),
                ),
            ),
            h_flex()
                .px_3p5()
                .py_3()
                .gap_4()
                .items_center()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_label()
                                .font_medium()
                                .text_color(c::text())
                                .child("Tool Approvals"),
                        )
                        .child(
                            div()
                                .text_caption()
                                .text_color(if draft.auto_approve_tools {
                                    c::yellow()
                                } else {
                                    c::text_subtle()
                                })
                                .child(if draft.auto_approve_tools {
                                    "Tools run automatically without prompts in scheduled runs and new chats."
                                } else {
                                    "Asks for your permission before running tools."
                                }),
                        ),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .p_0p5()
                        .gap_0p5()
                        .radius_control()
                        .border_1()
                        .border_color(if draft.auto_approve_tools {
                            c::yellow().opacity(0.45)
                        } else {
                            c::border()
                        })
                        .bg(c::bg())
                        .child(
                            div()
                                .id("bot-tools-ask")
                                .px_2()
                                .py_0p5()
                                .radius_control()
                                .cursor_pointer()
                                .text_caption()
                                .when(!draft.auto_approve_tools, |d| {
                                    d.bg(c::element_selected())
                                        .font_medium()
                                        .text_color(c::text())
                                })
                                .when(draft.auto_approve_tools, |d| {
                                    d.text_color(c::text_subtle())
                                        .hover(|s| s.text_color(c::text_muted()))
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(d) = this.bot_studio.draft.as_mut() {
                                        d.auto_approve_tools = false;
                                    }
                                    cx.notify();
                                }))
                                .child("Ask"),
                        )
                        .child(
                            div()
                                .id("bot-auto-approve-tools")
                                .px_2()
                                .py_0p5()
                                .radius_control()
                                .cursor_pointer()
                                .text_caption()
                                .when(draft.auto_approve_tools, |d| {
                                    d.bg(c::yellow().opacity(0.16))
                                        .font_medium()
                                        .text_color(c::yellow())
                                })
                                .when(!draft.auto_approve_tools, |d| {
                                    d.text_color(c::text_subtle())
                                        .hover(|s| s.text_color(c::text_muted()))
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(d) = this.bot_studio.draft.as_mut() {
                                        d.auto_approve_tools = true;
                                    }
                                    cx.notify();
                                }))
                                .child("Auto-approve"),
                        ),
                )
                .into_any_element(),
            bot_setting_row(
                "Max Run Duration",
                "Time limit per autonomous turn",
                h_flex()
                    .p_0p5()
                    .gap_0p5()
                    .radius_control()
                    .border_1()
                    .border_color(c::border())
                    .bg(c::bg())
                    .children(MAX_MINUTES_PRESETS.iter().enumerate().map(|(ix, mins)| {
                        let active = draft.max_minutes == *mins;
                        let m = *mins;
                        div()
                            .id(("bot-max-min", ix))
                            .px_2()
                            .py_0p5()
                            .radius_control()
                            .cursor_pointer()
                            .text_caption()
                            .when(active, |d| {
                                d.bg(c::element_selected())
                                    .font_medium()
                                    .text_color(c::text())
                            })
                            .when(!active, |d| {
                                d.text_color(c::text_subtle())
                                    .hover(|s| s.text_color(c::text_muted()))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(d) = this.bot_studio.draft.as_mut() {
                                    d.max_minutes = m;
                                }
                                cx.notify();
                            }))
                            .child(format!("{mins}m"))
                    }))
                    .into_any_element(),
            ),
        ];

        let schedule_desc = if draft.automatic {
            format!(
                "Runs automatically · {} ({})",
                format_cron_human(&draft.default_cron),
                if draft.timezone.is_empty() {
                    "UTC"
                } else {
                    draft.timezone.as_str()
                }
            )
        } else {
            "Manual runs only — toggle on for Kanban & scheduled automations".to_owned()
        };

        let mut schedule_rows = vec![bot_setting_row(
            "Automatic Schedule",
            &schedule_desc,
            bot_toggle_pill(
                "bot-auto-toggle",
                draft.automatic,
                cx.listener(|this, _, _, cx| {
                    if let Some(d) = this.bot_studio.draft.as_mut() {
                        d.automatic = !d.automatic;
                    }
                    cx.notify();
                }),
            ),
        )];

        if draft.automatic || self.bot_studio.show_schedule_config {
            schedule_rows.push(
                v_flex()
                    .px_3p5()
                    .py_3()
                    .gap_3()
                    .child(
                        v_flex().gap_1p5().child(field_label("Presets")).child(
                            h_flex().gap_1p5().flex_wrap().children(
                                SCHEDULE_PRESETS
                                    .iter()
                                    .enumerate()
                                    .map(|(ix, (label, expr))| {
                                        let active = draft.default_cron.trim() == *expr;
                                        let cron_val = (*expr).to_owned();
                                        div()
                                            .id(("bot-cron-preset", ix))
                                            .px_2p5()
                                            .py_1()
                                            .radius_control()
                                            .border_1()
                                            .border_color(if active {
                                                c::accent()
                                            } else {
                                                c::border()
                                            })
                                            .bg(if active {
                                                c::element_selected()
                                            } else {
                                                c::bg()
                                            })
                                            .cursor_pointer()
                                            .hover(|s| s.bg(c::element_hover()))
                                            .text_caption()
                                            .when(active, |d| d.font_medium())
                                            .text_color(if active {
                                                c::text()
                                            } else {
                                                c::text_muted()
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if let Some(d) = this.bot_studio.draft.as_mut() {
                                                    d.default_cron = cron_val.clone();
                                                }
                                                this.bot_studio.cron_input.update(cx, |s, cx| {
                                                    s.set_value(cron_val.clone(), window, cx)
                                                });
                                                cx.notify();
                                            }))
                                            .child(*label)
                                    }),
                            ),
                        ),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(field_label("5-Field Cron Expression"))
                                    .child(input_frame(&self.bot_studio.cron_input)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(field_label("IANA Timezone"))
                                    .child(input_frame(&self.bot_studio.tz_input)),
                            ),
                    )
                    .child(h_flex().gap_1().flex_wrap().children(
                        TIMEZONE_PRESETS.iter().enumerate().map(|(ix, tz)| {
                            let active = draft.timezone.trim() == *tz;
                            let tz_val = (*tz).to_owned();
                            div()
                                .id(("bot-tz-preset", ix))
                                .px_2()
                                .py_0p5()
                                .radius_control()
                                .border_1()
                                .border_color(if active { c::accent() } else { c::border() })
                                .bg(if active {
                                    c::element_selected()
                                } else {
                                    c::bg()
                                })
                                .cursor_pointer()
                                .hover(|s| s.bg(c::element_hover()))
                                .text_caption()
                                .text_color(if active { c::text() } else { c::text_subtle() })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(d) = this.bot_studio.draft.as_mut() {
                                        d.timezone = tz_val.clone();
                                    }
                                    this.bot_studio.tz_input.update(cx, |s, cx| {
                                        s.set_value(tz_val.clone(), window, cx)
                                    });
                                    cx.notify();
                                }))
                                .child(*tz)
                        }),
                    ))
                    .child(match schedule_check {
                        Ok(next_ts) => {
                            let now = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            let wait_mins = next_ts.saturating_sub(now) / 60;
                            let summary = if wait_mins < 60 {
                                format!("Valid schedule · next due in ~{wait_mins}m")
                            } else {
                                format!(
                                    "Valid schedule · next due in ~{}h {}m",
                                    wait_mins / 60,
                                    wait_mins % 60
                                )
                            };
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(div().size(px(6.)).rounded_full().bg(c::green()))
                                .child(div().text_caption().text_color(c::green()).child(summary))
                                .into_any_element()
                        }
                        Err(err) => h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(div().size(px(6.)).rounded_full().bg(c::red()))
                            .child(div().text_caption().text_color(c::red()).child(err))
                            .into_any_element(),
                    })
                    .into_any_element(),
            );
        } else {
            schedule_rows.push(
                div()
                    .id("bot-expand-schedule")
                    .px_3p5()
                    .py_2()
                    .cursor_pointer()
                    .text_caption()
                    .text_color(c::text_subtle())
                    .hover(|s| s.bg(c::element_hover()).text_color(c::text_muted()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.bot_studio.show_schedule_config = true;
                        cx.notify();
                    }))
                    .child(format!(
                        "Configure default cron & timezone ({})…",
                        format_cron_human(&draft.default_cron)
                    ))
                    .into_any_element(),
            );
        }

        v_flex()
            .gap_4()
            .child(bot_card(
                "Guardrails & Teamwork",
                None,
                None,
                guardrail_rows,
            ))
            .child(bot_card("Schedule", None, None, schedule_rows))
            .into_any_element()
    }
}

fn bot_card(
    title: &str,
    description: Option<&str>,
    header_action: Option<AnyElement>,
    rows: Vec<AnyElement>,
) -> AnyElement {
    let mut card = v_flex()
        .radius_surface()
        .border_1()
        .border_color(c::border())
        .bg(c::surface())
        .overflow_hidden()
        .child(
            h_flex()
                .px_3p5()
                .py_2p5()
                .gap_2()
                .items_center()
                .bg(c::panel())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_label()
                                .font_semibold()
                                .text_color(c::text())
                                .child(title.to_owned()),
                        )
                        .when_some(description, |col, desc| {
                            col.child(
                                div()
                                    .text_caption()
                                    .text_color(c::text_subtle())
                                    .child(desc.to_owned()),
                            )
                        }),
                )
                .when_some(header_action, |r, action| r.child(action)),
        );

    for row in rows {
        card = card.child(div().border_t_1().border_color(c::border()).child(row));
    }

    card.into_any_element()
}

fn bot_setting_row(title: &str, description: &str, control: AnyElement) -> AnyElement {
    h_flex()
        .px_3p5()
        .py_3()
        .gap_4()
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_label()
                        .font_medium()
                        .text_color(c::text())
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(c::text_subtle())
                        .child(description.to_owned()),
                ),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

fn bot_toggle_pill(
    id: &'static str,
    on: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    h_flex()
        .id(id)
        .px_2p5()
        .py_1()
        .gap_1p5()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(if on {
            c::accent().opacity(0.55)
        } else {
            c::border()
        })
        .bg(if on {
            c::accent().opacity(0.14)
        } else {
            c::bg()
        })
        .cursor_pointer()
        .hover(|s| s.bg(c::element_hover()))
        .on_click(on_click)
        .child(div().size(px(6.)).rounded_full().bg(if on {
            c::accent()
        } else {
            c::text_subtle()
        }))
        .child(
            div()
                .text_caption()
                .font_medium()
                .text_color(if on { c::text() } else { c::text_subtle() })
                .child(if on { "On" } else { "Off" }),
        )
        .into_any_element()
}

fn field_label(text: &str) -> AnyElement {
    div()
        .text_caption()
        .font_medium()
        .text_color(c::text_muted())
        .child(text.to_owned())
        .into_any_element()
}

fn input_frame(state: &Entity<TextareaState>) -> AnyElement {
    div()
        .radius_control()
        .border_1()
        .border_color(c::border())
        .bg(c::bg())
        .px_2p5()
        .py_1p5()
        .child(Textarea::new(state).appearance(false).bordered(false))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{synthesize_bot_from_goal, BOT_BLUEPRINTS};
    use crate::backend::{self, Provider, RunOptions};

    #[test]
    fn synthesize_bot_from_goal_detects_domain_language_and_schedule() {
        let colab = synthesize_bot_from_goal(
            "Daily Python PyTorch trainer on Colab GPU that tracks loss",
            "00000000-0000-4000-8000-000000000003".into(),
            Provider::Claude,
            RunOptions::default(),
            &[],
        );
        assert_eq!(colab.name, "Python Colab ML Bot");
        assert!(colab.automatic);
        assert_eq!(colab.default_cron, "0 9 * * *");
        assert_eq!(colab.memory_budget, 8000);
        assert!(colab.agent.contains("colab_exec"));

        let rust_rev = synthesize_bot_from_goal(
            "Strict Rust security reviewer checking unsafe blocks and panics",
            "00000000-0000-4000-8000-000000000004".into(),
            Provider::OpenCode,
            RunOptions {
                model: "gpt-5".into(),
                reasoning: "high".into(),
            },
            &[],
        );
        assert_eq!(rust_rev.name, "Rust Review Specialist");
        assert!(!rust_rev.automatic);
        assert!(!rust_rev.auto_approve_tools);
        assert!(!colab.auto_approve_tools);
        assert!(rust_rev.options.reasoning.is_empty());
    }

    #[test]
    fn all_blueprints_have_valid_schedules_colors_and_budgets() {
        for bp in BOT_BLUEPRINTS {
            assert!(bp.color.starts_with('#') && bp.color.len() == 7);
            assert!([1000, 3000, 8000].contains(&bp.memory_budget));
            assert!((1..=120).contains(&bp.max_minutes));
            assert!(backend::bots_next_due(bp.default_cron, "UTC").is_ok());
        }
    }
}
