//! Mandatory Velum Beads Policy, Triad Role Routing & Turn Compliance Engine.
//!
//! Coordinates the three-tier multi-agent architecture across Velum Code 2:
//! - **Orchestrator** (default `muse`): owns `.beads/`, decomposes work into a
//!   DAG/Convoy, assigns tiers/labels, dispatches via `beads_convoy`, verifies
//!   results, and captures durable `beads_memory`.
//! - **Workhorse** (default `antigravity`): default executor for standard
//!   implementation, refactors, UI, tests, and multi-file coding beads.
//! - **Specialist** (default `codex`): automatically handles beads tagged for
//!   assets, 3D/Forge, design, architecture, security, or hard choices (`P0`),
//!   and receives automatic escalations when a Workhorse bead fails.
//!
//! Also enforces Beads usage across all providers (`Off` / `Required` / `Strict`)
//! via auto-initialization, role-aware prompt contracts, strict pre-action tool
//! gating, and post-turn git-diff compliance auditing.

use crate::app_handle::AppHandle;
use crate::beads::{self, Bead, BeadKind, CreateBeadInput};
use crate::provider_models::RunOptions;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_EVENTS: usize = 60;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn default_true() -> bool {
    true
}

fn default_orchestrator() -> String {
    "muse".to_owned()
}

fn default_workhorse() -> String {
    "antigravity".to_owned()
}

fn default_specialist() -> String {
    "codex".to_owned()
}

pub fn default_specialist_labels() -> Vec<String> {
    vec![
        "asset".into(),
        "assets".into(),
        "forge".into(),
        "3d".into(),
        "design".into(),
        "hard".into(),
        "architecture".into(),
        "architect".into(),
        "security".into(),
        "decision".into(),
        "complex".into(),
        "escalated".into(),
    ]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeadsEnforcementMode {
    Off,
    #[default]
    Required,
    Strict,
}

impl BeadsEnforcementMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "disabled" | "none" | "advisory" => Ok(Self::Off),
            "required" | "mandatory" | "nudge" | "on" => Ok(Self::Required),
            "strict" | "enforced" | "hard" => Ok(Self::Strict),
            other => Err(format!(
                "Unknown Beads enforcement mode `{other}`. Use: off, required, strict."
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Required => "required",
            Self::Strict => "strict",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Required => "Required",
            Self::Strict => "Strict",
        }
    }

    pub fn is_mandatory(&self) -> bool {
        !matches!(self, Self::Off)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriadRole {
    Orchestrator,
    Workhorse,
    Specialist,
}

impl TriadRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Workhorse => "workhorse",
            Self::Specialist => "specialist",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Orchestrator => "Orchestrator",
            Self::Workhorse => "Workhorse",
            Self::Specialist => "Specialist",
        }
    }

    pub fn gas_town_role(&self) -> &'static str {
        match self {
            Self::Orchestrator => "mayor",
            Self::Workhorse => "polecat",
            Self::Specialist => "architect",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeadsTriadConfig {
    #[serde(default)]
    pub enforcement: BeadsEnforcementMode,
    #[serde(default = "default_true")]
    pub auto_init: bool,
    #[serde(default = "default_true")]
    pub triad_routing_enabled: bool,
    #[serde(default = "default_orchestrator")]
    pub orchestrator_provider: String,
    #[serde(default)]
    pub orchestrator_options: RunOptions,
    #[serde(default = "default_workhorse")]
    pub workhorse_provider: String,
    #[serde(default)]
    pub workhorse_options: RunOptions,
    #[serde(default = "default_specialist")]
    pub specialist_provider: String,
    #[serde(default)]
    pub specialist_options: RunOptions,
    #[serde(default = "default_specialist_labels")]
    pub specialist_labels: Vec<String>,
    /// Beads with `priority <= specialist_max_priority` (default `0` = P0 critical)
    /// automatically route to the Specialist provider.
    #[serde(default)]
    pub specialist_max_priority: u8,
    #[serde(default = "default_true")]
    pub auto_escalate_to_specialist: bool,
    #[serde(default)]
    pub auto_create_audit_bead: bool,
}

impl Default for BeadsTriadConfig {
    fn default() -> Self {
        Self {
            enforcement: BeadsEnforcementMode::Required,
            auto_init: true,
            triad_routing_enabled: true,
            orchestrator_provider: default_orchestrator(),
            orchestrator_options: RunOptions::default(),
            workhorse_provider: default_workhorse(),
            workhorse_options: RunOptions::default(),
            specialist_provider: default_specialist(),
            specialist_options: RunOptions::default(),
            specialist_labels: default_specialist_labels(),
            specialist_max_priority: 0,
            auto_escalate_to_specialist: true,
            auto_create_audit_bead: false,
        }
    }
}

impl BeadsTriadConfig {
    pub fn normalized(mut self) -> Self {
        self.orchestrator_provider = normalize_provider_id(&self.orchestrator_provider, "muse");
        self.workhorse_provider = normalize_provider_id(&self.workhorse_provider, "antigravity");
        self.specialist_provider = normalize_provider_id(&self.specialist_provider, "codex");
        self.specialist_max_priority = self.specialist_max_priority.min(4);
        let mut labels: Vec<String> = self
            .specialist_labels
            .into_iter()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect();
        labels.sort();
        labels.dedup();
        if labels.is_empty() {
            labels = default_specialist_labels();
        }
        self.specialist_labels = labels;
        self
    }

    pub fn summary_json(&self) -> Value {
        json!({
            "enforcement": self.enforcement.as_str(),
            "auto_init": self.auto_init,
            "triad_routing_enabled": self.triad_routing_enabled,
            "orchestrator": self.orchestrator_provider,
            "workhorse": self.workhorse_provider,
            "specialist": self.specialist_provider,
            "specialist_labels": self.specialist_labels,
            "specialist_max_priority": self.specialist_max_priority,
            "auto_escalate_to_specialist": self.auto_escalate_to_specialist,
        })
    }
}

fn normalize_provider_id(raw: &str, fallback: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "muse" => "muse".into(),
        "codex" => "codex".into(),
        "claude" => "claude".into(),
        "hermes" => "hermes".into(),
        "antigravity" | "agy" => "antigravity".into(),
        "bonsai" | "bonsai-fast" => "bonsai".into(),
        "opencode" => "opencode".into(),
        "subq" => "subq".into(),
        "mimo" => "mimo".into(),
        "sillytavern" => "sillytavern".into(),
        _ => fallback.into(),
    }
}

fn strip_worker_suffix(raw: &str) -> &str {
    if let Some((prefix, suffix)) = raw.rsplit_once("-w") {
        if !prefix.is_empty() && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            return prefix;
        }
    }
    raw
}

pub(crate) fn canonical_provider_from_agent(raw: &str) -> Option<&'static str> {
    let base = raw.trim().to_ascii_lowercase();
    let head = base.split(':').next().unwrap_or(&base);
    let stripped = strip_worker_suffix(head);
    match stripped {
        "muse" => Some("muse"),
        "codex" => Some("codex"),
        "claude" => Some("claude"),
        "hermes" => Some("hermes"),
        "antigravity" | "agy" => Some("antigravity"),
        "bonsai" | "bonsai-fast" => Some("bonsai"),
        "opencode" => Some("opencode"),
        "subq" => Some("subq"),
        "mimo" => Some("mimo"),
        "sillytavern" => Some("sillytavern"),
        _ => None,
    }
}

fn canonical_or_raw(raw: &str) -> String {
    canonical_provider_from_agent(raw)
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let base = raw.trim().to_ascii_lowercase();
            let head = base.split(':').next().unwrap_or(&base);
            strip_worker_suffix(head).to_owned()
        })
}

fn known_provider_id(raw: &str) -> Option<&'static str> {
    canonical_provider_from_agent(raw)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedBeadRoute {
    pub role: TriadRole,
    pub provider: String,
    pub options: RunOptions,
    pub reason: String,
}

/// Determine which Triad role a given canonical agent ID belongs to.
pub fn role_for_agent(agent: &str, cfg: &BeadsTriadConfig) -> TriadRole {
    let base = canonical_or_raw(agent);
    if base == canonical_or_raw(&cfg.orchestrator_provider) {
        TriadRole::Orchestrator
    } else if base == canonical_or_raw(&cfg.specialist_provider) {
        TriadRole::Specialist
    } else {
        TriadRole::Workhorse
    }
}

/// Resolve the provider, model options, and Triad role for a specific Bead.
pub fn resolve_bead_route(
    bead: &Bead,
    cfg: &BeadsTriadConfig,
    fallback_provider: &str,
    fallback_options: &RunOptions,
) -> ResolvedBeadRoute {
    // 1. Explicit provider assignee on the bead always wins.
    if let Some(assignee) = bead.assignee.as_deref() {
        if let Some(provider_id) = known_provider_id(assignee) {
            let (role, options) = if provider_id == canonical_or_raw(&cfg.orchestrator_provider) {
                (TriadRole::Orchestrator, cfg.orchestrator_options.clone())
            } else if provider_id == canonical_or_raw(&cfg.specialist_provider) {
                (TriadRole::Specialist, cfg.specialist_options.clone())
            } else if provider_id == canonical_or_raw(&cfg.workhorse_provider) {
                (TriadRole::Workhorse, cfg.workhorse_options.clone())
            } else {
                (TriadRole::Workhorse, fallback_options.clone())
            };
            return ResolvedBeadRoute {
                role,
                provider: provider_id.to_owned(),
                options,
                reason: format!("assigned:{provider_id}"),
            };
        }
    }

    if !cfg.triad_routing_enabled {
        let provider_id = normalize_provider_id(fallback_provider, &cfg.workhorse_provider);
        let role = role_for_agent(&provider_id, cfg);
        return ResolvedBeadRoute {
            role,
            provider: provider_id,
            options: fallback_options.clone(),
            reason: "single-provider".into(),
        };
    }

    // 2. Specialist labels (asset, 3d, forge, hard, architecture, decision, escalated...)
    for label in &bead.labels {
        let norm = label.trim().to_ascii_lowercase();
        if cfg.specialist_labels.iter().any(|s| s == &norm) {
            return ResolvedBeadRoute {
                role: TriadRole::Specialist,
                provider: cfg.specialist_provider.clone(),
                options: cfg.specialist_options.clone(),
                reason: format!("label:{norm}"),
            };
        }
    }

    // 3. Critical priority threshold (default P0 -> Specialist)
    if bead.priority <= cfg.specialist_max_priority {
        return ResolvedBeadRoute {
            role: TriadRole::Specialist,
            provider: cfg.specialist_provider.clone(),
            options: cfg.specialist_options.clone(),
            reason: format!("priority:P{}", bead.priority),
        };
    }

    // 4. Planning / container / orchestration labels -> Orchestrator
    let is_orchestrator_task = matches!(
        bead.kind,
        BeadKind::Convoy | BeadKind::Epic | BeadKind::Molecule
    ) || bead.labels.iter().any(|l| {
        matches!(
            l.trim().to_ascii_lowercase().as_str(),
            "orchestrate" | "orchestrator" | "plan" | "planning" | "triage" | "mayor"
        )
    });
    if is_orchestrator_task {
        return ResolvedBeadRoute {
            role: TriadRole::Orchestrator,
            provider: cfg.orchestrator_provider.clone(),
            options: cfg.orchestrator_options.clone(),
            reason: "orchestrator".into(),
        };
    }

    // 5. Default execution -> Workhorse (Antigravity)
    ResolvedBeadRoute {
        role: TriadRole::Workhorse,
        provider: cfg.workhorse_provider.clone(),
        options: cfg.workhorse_options.clone(),
        reason: "workhorse".into(),
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeadsComplianceStats {
    #[serde(default)]
    pub compliant_turns: u64,
    #[serde(default)]
    pub off_bead_violations: u64,
    #[serde(default)]
    pub strict_blocks: u64,
    #[serde(default)]
    pub specialist_escalations: u64,
    #[serde(default)]
    pub auto_captured_beads: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComplianceEvent {
    pub id: String,
    pub ts: i64,
    pub kind: String,
    pub agent: String,
    pub summary: String,
    #[serde(default)]
    pub session_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeadsPolicySnapshot {
    #[serde(default)]
    pub config: BeadsTriadConfig,
    #[serde(default)]
    pub stats: BeadsComplianceStats,
    #[serde(default)]
    pub events: Vec<ComplianceEvent>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskStore {
    #[serde(default)]
    config: BeadsTriadConfig,
    #[serde(default)]
    stats: BeadsComplianceStats,
    #[serde(default)]
    events: Vec<ComplianceEvent>,
}

#[derive(Clone, Debug)]
struct PendingComplianceNudge {
    message: String,
    #[allow(dead_code)]
    created_at: i64,
}

pub struct BeadsPolicyState {
    path: PathBuf,
    store: Mutex<DiskStore>,
    pending_nudges: Mutex<HashMap<String, PendingComplianceNudge>>,
}

impl BeadsPolicyState {
    pub fn load_or_default(path: PathBuf) -> Self {
        let mut disk = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<DiskStore>(&raw).ok())
            .unwrap_or_default();
        disk.config = disk.config.normalized();
        Self {
            path,
            store: Mutex::new(disk),
            pending_nudges: Mutex::new(HashMap::new()),
        }
    }

    fn persist_unlocked(&self, disk: &DiskStore) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = crate::storage::write_json(&self.path, disk);
    }

    pub fn config(&self) -> BeadsTriadConfig {
        self.store
            .lock()
            .map(|s| s.config.clone())
            .unwrap_or_default()
    }

    pub fn save_config(&self, next: BeadsTriadConfig) -> BeadsTriadConfig {
        let clean = next.normalized();
        if let Ok(mut disk) = self.store.lock() {
            disk.config = clean.clone();
            self.persist_unlocked(&disk);
        }
        clean
    }

    pub fn snapshot(&self) -> BeadsPolicySnapshot {
        let disk = self.store.lock().map(|s| s.clone()).unwrap_or_default();
        BeadsPolicySnapshot {
            config: disk.config,
            stats: disk.stats,
            events: disk.events,
        }
    }

    pub fn has_pending_nudge(&self, session_id: &str) -> bool {
        self.pending_nudges
            .lock()
            .map(|m| m.contains_key(session_id))
            .unwrap_or(false)
    }

    pub fn drain_compliance_nudge(&self, session_id: &str) -> String {
        let pending = self
            .pending_nudges
            .lock()
            .ok()
            .and_then(|mut m| m.remove(session_id));
        match pending {
            Some(n) => format!(
                "<velum-beads-compliance>\n{}\n</velum-beads-compliance>\n\n",
                n.message
            ),
            None => String::new(),
        }
    }

    pub fn queue_compliance_nudge(&self, session_id: &str, message: impl Into<String>) {
        if let Ok(mut m) = self.pending_nudges.lock() {
            m.insert(
                session_id.to_owned(),
                PendingComplianceNudge {
                    message: message.into(),
                    created_at: now_secs(),
                },
            );
        }
    }

    fn push_event(
        &self,
        kind: &str,
        agent: &str,
        summary: impl Into<String>,
        session_id: &str,
        update_stats: impl FnOnce(&mut BeadsComplianceStats),
    ) {
        if let Ok(mut disk) = self.store.lock() {
            update_stats(&mut disk.stats);
            disk.events.insert(
                0,
                ComplianceEvent {
                    id: format!("bc-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                    ts: now_secs(),
                    kind: kind.to_owned(),
                    agent: agent.to_owned(),
                    summary: summary.into(),
                    session_id: session_id.to_owned(),
                },
            );
            if disk.events.len() > MAX_EVENTS {
                disk.events.truncate(MAX_EVENTS);
            }
            self.persist_unlocked(&disk);
        }
    }

    pub fn record_strict_block(&self, app: &AppHandle, agent: &str, tool: &str, session_id: &str) {
        self.push_event(
            "strict_gate_blocked",
            agent,
            format!("Blocked `{tool}` — no active pinned bead in Strict mode."),
            session_id,
            |st| st.strict_blocks += 1,
        );
        emit_policy_changed(app, &self.snapshot());
    }

    pub fn record_escalation(
        &self,
        app: &AppHandle,
        bead_id: &str,
        from_provider: &str,
        to_provider: &str,
    ) {
        self.push_event(
            "specialist_escalation",
            to_provider,
            format!("Escalated `{bead_id}` from `{from_provider}` to specialist `{to_provider}`."),
            "",
            |st| st.specialist_escalations += 1,
        );
        emit_policy_changed(app, &self.snapshot());
    }
}

pub fn emit_policy_changed(app: &AppHandle, snapshot: &BeadsPolicySnapshot) {
    let _ = app.emit("beads-policy-changed", snapshot);
}

pub fn setup(app: &AppHandle) {
    let config_dir = crate::paths::config_dir_override()
        .or_else(|| app.path().app_config_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let path = config_dir.join("beads_policy.json");
    app.manage(BeadsPolicyState::load_or_default(path));
}

pub fn current_config(app: &AppHandle) -> BeadsTriadConfig {
    app.try_state::<BeadsPolicyState>()
        .map(|s| s.config())
        .unwrap_or_default()
}

/// Snapshot non-`.beads/` dirty file paths via `git status --porcelain`.
/// Returns an empty set for non-git workspaces or on error.
pub fn snapshot_dirty_files(workspace: &Path) -> BTreeSet<String> {
    let mut cmd = Command::new("git");
    cmd.args(["status", "--porcelain", "--untracked-files=normal"])
        .current_dir(workspace);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(output) = cmd.output() else {
        return BTreeSet::new();
    };
    if !output.status.success() {
        return BTreeSet::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut files = BTreeSet::new();
    for line in text.lines() {
        if line.len() < 4 {
            continue;
        }
        let path = line[3..].trim().trim_matches('"');
        let norm = path.replace('\\', "/");
        if norm.is_empty()
            || norm == ".beads"
            || norm.starts_with(".beads/")
            || norm.contains(" -> .beads/")
        {
            continue;
        }
        files.insert(format!("{}:{}", &line[..2], norm));
    }
    files
}

pub struct TurnComplianceCheck {
    pub session_id: String,
    pub workspace: PathBuf,
    pub agent_id: String,
    pub user_prompt: String,
    pub before_dirty: BTreeSet<String>,
    pub beads_touched: bool,
}

fn has_active_in_progress_hook(workspace: &Path, agent_id: &str) -> bool {
    beads::check_hook(workspace, agent_id)
        .ok()
        .is_some_and(|v| {
            let has_work = v.get("has_work").and_then(Value::as_bool).unwrap_or(false);
            if !has_work {
                return false;
            }
            let has_bead_id = v
                .get("hook")
                .and_then(|h| h.get("bead_id"))
                .and_then(Value::as_str)
                .is_some_and(|id| !id.trim().is_empty());
            let is_in_progress = v
                .get("bead")
                .and_then(|b| b.get("status"))
                .and_then(Value::as_str)
                .is_some_and(|st| st == beads::BeadStatus::InProgress.as_str());
            has_bead_id && is_in_progress
        })
}

/// Post-turn compliance audit across all providers (works even when a CLI edits
/// files through its own native edit/shell tools instead of Velum MCP tools).
/// Returns an optional user-facing notice string when a violation or auto-capture happens.
pub fn observe_completed_turn(app: &AppHandle, check: TurnComplianceCheck) -> Option<String> {
    let state = app.try_state::<BeadsPolicyState>()?;
    let cfg = state.config();
    if !cfg.enforcement.is_mandatory() {
        return None;
    }

    let after_dirty = snapshot_dirty_files(&check.workspace);
    let newly_mutated: Vec<String> = after_dirty
        .difference(&check.before_dirty)
        .map(|entry| {
            entry
                .split_once(':')
                .map(|(_, p)| p.to_owned())
                .unwrap_or_else(|| entry.clone())
        })
        .collect();

    if newly_mutated.is_empty() {
        return None;
    }

    let has_active_hook = has_active_in_progress_hook(&check.workspace, &check.agent_id);

    if check.beads_touched || has_active_hook {
        state.push_event(
            "compliant_turn",
            &check.agent_id,
            format!(
                "Tracked {} mutated file(s) under active Beads workflow.",
                newly_mutated.len()
            ),
            &check.session_id,
            |st| st.compliant_turns += 1,
        );
        emit_policy_changed(app, &state.snapshot());
        return None;
    }

    let sample_files: String = newly_mutated
        .iter()
        .take(5)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let extra = newly_mutated.len().saturating_sub(5);
    let files_desc = if extra > 0 {
        format!("{sample_files} (+{extra} more)")
    } else {
        sample_files
    };

    let mut auto_id: Option<String> = None;
    if cfg.enforcement == BeadsEnforcementMode::Strict && cfg.auto_create_audit_bead {
        let short_prompt: String = check
            .user_prompt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(72)
            .collect();
        let title = if short_prompt.is_empty() {
            format!("[Off-Bead Capture] {} file(s) changed", newly_mutated.len())
        } else {
            format!("[Off-Bead Capture] {short_prompt}")
        };
        if let Ok(bead) = beads::create_bead(
            &check.workspace,
            CreateBeadInput {
                title,
                description: format!(
                    "Auto-captured off-bead workspace edits by `{}`: {files_desc}",
                    check.agent_id
                ),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: None,
                labels: vec!["off-bead-capture".into()],
                blocked_by: vec![],
            },
        ) {
            let role = role_for_agent(&check.agent_id, &cfg).gas_town_role();
            let _ = beads::claim_bead(&check.workspace, &bead.id, &check.agent_id);
            let _ = beads::pin_hook(
                &check.workspace,
                &check.agent_id,
                &bead.id,
                Some(role),
                None,
                None,
                Some("Auto-captured by Strict Mandatory Beads compliance auditor."),
            );
            auto_id = Some(bead.id);
        }
    }

    if let Some(id) = &auto_id {
        state.queue_compliance_nudge(
            &check.session_id,
            format!(
                "MANDATORY BEADS AUDIT: Your previous turn modified {files_desc} without claiming a bead. \
                 Strict mode auto-created and pinned `{id}` for you. Review/close `{id}` with a concrete summary \
                 via `beads_manage(action=\"close\", id=\"{id}\", summary=\"...\")` before moving on."
            ),
        );
        state.push_event(
            "auto_captured_bead",
            &check.agent_id,
            format!("Auto-created & pinned `{id}` for off-bead edits: {files_desc}"),
            &check.session_id,
            |st| {
                st.off_bead_violations += 1;
                st.auto_captured_beads += 1;
            },
        );
        emit_policy_changed(app, &state.snapshot());
        Some(format!(
            "Mandatory Beads (Strict): `{}` edited {files_desc} off-bead — auto-captured & pinned as `{id}`.",
            check.agent_id
        ))
    } else {
        state.queue_compliance_nudge(
            &check.session_id,
            format!(
                "MANDATORY BEADS COMPLIANCE VIOLATION: Your previous turn modified {files_desc} without an active claimed & pinned bead. \
                 Before doing any further work, retroactively record or claim a bead via `beads_manage(action=\"create\"|\"claim\")`, \
                 pin it with `beads_hook(action=\"pin\")`, and close it with a concrete summary when finished."
            ),
        );
        state.push_event(
            "off_bead_edits",
            &check.agent_id,
            format!("Modified {files_desc} without an active bead."),
            &check.session_id,
            |st| st.off_bead_violations += 1,
        );
        emit_policy_changed(app, &state.snapshot());
        Some(format!(
            "Mandatory Beads ({}): `{}` modified {files_desc} without an active bead. A compliance directive is queued for the next turn.",
            cfg.enforcement.label(),
            check.agent_id
        ))
    }
}

/// Verify whether `agent_id` is allowed to invoke a mutating host tool under
/// Strict enforcement. Returns `Ok(())` when allowed or an actionable error.
pub fn enforce_strict_tool_gate(
    app: &AppHandle,
    workspace: &Path,
    agent_id: &str,
    tool_name: &str,
    session_id: &str,
) -> Result<(), String> {
    let Some(state) = app.try_state::<BeadsPolicyState>() else {
        return Ok(());
    };
    let cfg = state.config();
    if cfg.enforcement != BeadsEnforcementMode::Strict {
        return Ok(());
    }
    let has_hook = has_active_in_progress_hook(workspace, agent_id);
    if has_hook {
        return Ok(());
    }
    // Allow Orchestrator launching `beads_convoy` if at least one ready/open bead exists.
    if tool_name == "beads_convoy" && role_for_agent(agent_id, &cfg) == TriadRole::Orchestrator {
        let has_ready = beads::ready_beads(workspace, 1)
            .map(|list| !list.is_empty())
            .unwrap_or(false);
        if has_ready {
            return Ok(());
        }
    }
    state.record_strict_block(app, agent_id, tool_name, session_id);
    Err(format!(
        "Mandatory Beads (Strict): `{agent_id}` must claim/create a bead via `beads_manage` and pin it via `beads_hook(action=\"pin\")` before calling `{tool_name}`."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beads::{BeadKind, BeadStatus};

    fn sample_bead(kind: BeadKind, priority: u8, labels: &[&str], assignee: Option<&str>) -> Bead {
        Bead {
            id: "vb-test".into(),
            title: "Sample".into(),
            description: String::new(),
            kind,
            status: BeadStatus::Open,
            priority,
            parent_id: None,
            assignee: assignee.map(str::to_owned),
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            deps: vec![],
            notes: vec![],
            handoffs: vec![],
            close_summary: None,
            compacted: false,
            created_at: String::new(),
            updated_at: String::new(),
            closed_at: None,
        }
    }

    #[test]
    fn default_triad_routes_workhorse_specialist_and_orchestrator() {
        let cfg = BeadsTriadConfig::default();
        assert_eq!(cfg.enforcement, BeadsEnforcementMode::Required);
        assert_eq!(cfg.orchestrator_provider, "muse");
        assert_eq!(cfg.workhorse_provider, "antigravity");
        assert_eq!(cfg.specialist_provider, "codex");

        let normal = sample_bead(BeadKind::Task, 2, &["ui"], None);
        let r = resolve_bead_route(&normal, &cfg, "claude", &RunOptions::default());
        assert_eq!(r.provider, "antigravity");
        assert_eq!(r.role, TriadRole::Workhorse);

        let asset = sample_bead(BeadKind::Task, 2, &["asset", "ui"], None);
        let r_asset = resolve_bead_route(&asset, &cfg, "claude", &RunOptions::default());
        assert_eq!(r_asset.provider, "codex");
        assert_eq!(r_asset.role, TriadRole::Specialist);

        let p0 = sample_bead(BeadKind::Bug, 0, &[], None);
        let r_p0 = resolve_bead_route(&p0, &cfg, "claude", &RunOptions::default());
        assert_eq!(r_p0.provider, "codex");
        assert_eq!(r_p0.role, TriadRole::Specialist);

        let epic = sample_bead(BeadKind::Epic, 1, &[], None);
        let r_epic = resolve_bead_route(&epic, &cfg, "claude", &RunOptions::default());
        assert_eq!(r_epic.provider, "muse");
        assert_eq!(r_epic.role, TriadRole::Orchestrator);

        // Explicit assignee always overrides labels
        let pinned = sample_bead(BeadKind::Task, 2, &["asset"], Some("antigravity"));
        let r_pinned = resolve_bead_route(&pinned, &cfg, "claude", &RunOptions::default());
        assert_eq!(r_pinned.provider, "antigravity");
        assert_eq!(r_pinned.reason, "assigned:antigravity");
    }

    #[test]
    fn role_for_agent_maps_triad_identities() {
        let cfg = BeadsTriadConfig::default();
        assert_eq!(role_for_agent("muse", &cfg), TriadRole::Orchestrator);
        assert_eq!(
            role_for_agent("muse:planner", &cfg),
            TriadRole::Orchestrator
        );
        assert_eq!(role_for_agent("muse-w1", &cfg), TriadRole::Orchestrator);
        assert_eq!(role_for_agent("antigravity", &cfg), TriadRole::Workhorse);
        assert_eq!(role_for_agent("antigravity-w3", &cfg), TriadRole::Workhorse);
        assert_eq!(role_for_agent("agy", &cfg), TriadRole::Workhorse);
        assert_eq!(role_for_agent("agy-w12", &cfg), TriadRole::Workhorse);
        assert_eq!(role_for_agent("codex", &cfg), TriadRole::Specialist);
        assert_eq!(role_for_agent("codex-w2", &cfg), TriadRole::Specialist);
        assert_eq!(role_for_agent("CODEX-W99", &cfg), TriadRole::Specialist);

        // Aliases with custom Triad config
        let custom = BeadsTriadConfig {
            orchestrator_provider: "bonsai".into(),
            specialist_provider: "antigravity".into(),
            ..Default::default()
        };
        assert_eq!(
            role_for_agent("bonsai-fast", &custom),
            TriadRole::Orchestrator
        );
        assert_eq!(
            role_for_agent("bonsai-fast-w4", &custom),
            TriadRole::Orchestrator
        );
        assert_eq!(role_for_agent("agy-w2", &custom), TriadRole::Specialist);
    }

    #[test]
    fn known_provider_id_strips_worker_suffix_and_resolves_aliases() {
        assert_eq!(known_provider_id("codex-w2"), Some("codex"));
        assert_eq!(known_provider_id("muse-w1"), Some("muse"));
        assert_eq!(known_provider_id("agy-w10"), Some("antigravity"));
        assert_eq!(known_provider_id("bonsai-fast-w3"), Some("bonsai"));
        assert_eq!(known_provider_id("bonsai-fast:quick"), Some("bonsai"));
        assert_eq!(known_provider_id("codex-worker"), None);

        // Worker-suffixed assignee still routes to the right provider & Triad role
        let cfg = BeadsTriadConfig::default();
        let assigned_worker = sample_bead(BeadKind::Task, 2, &[], Some("codex-w2"));
        let route = resolve_bead_route(&assigned_worker, &cfg, "claude", &RunOptions::default());
        assert_eq!(route.provider, "codex");
        assert_eq!(route.role, TriadRole::Specialist);
        assert_eq!(route.reason, "assigned:codex");
    }

    #[test]
    fn compliance_nudge_queues_and_drains_once() {
        let tmp = std::env::temp_dir().join(format!(
            "velum-beads-policy-test-{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        let state = BeadsPolicyState::load_or_default(tmp.clone());
        assert!(!state.has_pending_nudge("s1"));
        state.queue_compliance_nudge("s1", "Track your diff.");
        assert!(state.has_pending_nudge("s1"));
        let block = state.drain_compliance_nudge("s1");
        assert!(block.contains("<velum-beads-compliance>"));
        assert!(block.contains("Track your diff."));
        assert!(!state.has_pending_nudge("s1"));
        assert!(state.drain_compliance_nudge("s1").is_empty());
        let _ = fs::remove_file(tmp);
    }

    #[test]
    fn active_hook_check_requires_in_progress_bead_status() {
        let ws = std::env::temp_dir().join(format!(
            "velum-beads-policy-hook-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&ws).unwrap();
        beads::init(&ws, Some("vb")).unwrap();
        let bead = beads::create_bead(
            &ws,
            CreateBeadInput {
                title: "Track work".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .unwrap();

        // Pinned Open (unclaimed) bead does not satisfy InProgress active hook check.
        beads::pin_hook(&ws, "codex", &bead.id, None, None, None, None).unwrap();
        assert!(!has_active_in_progress_hook(&ws, "codex"));

        // Claiming transitions bead to InProgress -> active hook check passes.
        beads::claim_bead(&ws, &bead.id, "codex").unwrap();
        assert!(has_active_in_progress_hook(&ws, "codex"));

        let _ = fs::remove_dir_all(&ws);
    }
}
