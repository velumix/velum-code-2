//! Velum Beads (`velum_beads`): Native Rust implementation of Gas Town + Beads.
//!
//! Solves AI agent context loss ("50 First Dates") with:
//! - Git-backed, merge-friendly JSONL source of truth (`.beads/beads.jsonl`,
//!   `.beads/memory.jsonl`, `.beads/hooks.json`, `.beads/config.json`)
//! - Local SQLite read/FTS query cache (`.beads/cache.db`, gitignored) hydrated
//!   automatically whenever `.beads/beads.jsonl` changes
//! - Collision-resistant SHA-256 hash IDs (`vb-a1b2`) + hierarchical child IDs
//!   (`vb-a1b2.1`) to avoid multi-branch Git merge conflicts
//! - Typed dependency DAG (`blocks`, `parent_child`, `related`, `discovered_from`)
//!   with DFS cycle rejection and deterministic `ready()` queue math
//! - Gas Town orchestration primitives: atomic `claim`, `convoy` batching,
//!   reusable `molecule` pouring, ephemeral `wisp` burn-on-close, GUPP agent
//!   `hooks` ("If there is work on your hook, you must run it"), durable project
//!   `memory`, semantic `compact`, and compact ~300-token `prime` briefings.

use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const BEADS_DIR: &str = ".beads";
const BEADS_JSONL: &str = "beads.jsonl";
const MEMORY_JSONL: &str = "memory.jsonl";
const MAIL_JSONL: &str = "mail.jsonl";
const HOOKS_JSON: &str = "hooks.json";
const AGENTS_JSON: &str = "agents.json";
const CONFIG_JSON: &str = "config.json";
const CACHE_DB: &str = "cache.db";

fn store_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Stable Gas Town / Beads agent identity shared by runner prompt injection,
/// MCP `beads_*` tool defaults, and GPUI Chat pin/claim actions so GUPP hooks
/// and mail survive thread switches and app restarts.
pub fn canonical_agent_id(provider: crate::providers::Provider, bot_name: Option<&str>) -> String {
    if let Some(raw) = bot_name.map(str::trim).filter(|s| !s.is_empty()) {
        let mut slug = String::with_capacity(raw.len());
        let mut prev_dash = false;
        for ch in raw.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                prev_dash = false;
            } else if ch == '_' {
                slug.push('_');
                prev_dash = false;
            } else if !slug.is_empty() && !prev_dash {
                slug.push('-');
                prev_dash = true;
            }
        }
        let slug = slug.trim_matches('-').to_string();
        if !slug.is_empty() {
            return slug;
        }
    }
    match provider {
        crate::providers::Provider::Muse => "muse",
        crate::providers::Provider::Codex => "codex",
        crate::providers::Provider::Claude => "claude",
        crate::providers::Provider::Hermes => "hermes",
        crate::providers::Provider::Antigravity => "antigravity",
        crate::providers::Provider::Bonsai => "bonsai",
        crate::providers::Provider::OpenCode => "opencode",
        crate::providers::Provider::SubQ => "subq",
        crate::providers::Provider::MiMo => "mimo",
        crate::providers::Provider::SillyTavern => "sillytavern",
    }
    .to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BeadKind {
    Task,
    Bug,
    Feature,
    Epic,
    Convoy,
    Molecule,
    Wisp,
}

impl BeadKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "task" => Ok(Self::Task),
            "bug" | "fix" => Ok(Self::Bug),
            "feature" | "feat" => Ok(Self::Feature),
            "epic" => Ok(Self::Epic),
            "convoy" => Ok(Self::Convoy),
            "molecule" | "mol" => Ok(Self::Molecule),
            "wisp" => Ok(Self::Wisp),
            other => Err(format!(
                "Unknown bead kind `{other}`. Use: task, bug, feature, epic, convoy, molecule, wisp."
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Bug => "bug",
            Self::Feature => "feature",
            Self::Epic => "epic",
            Self::Convoy => "convoy",
            Self::Molecule => "molecule",
            Self::Wisp => "wisp",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BeadStatus {
    Open,
    InProgress,
    Blocked,
    Closed,
}

impl BeadStatus {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "open" | "todo" | "ready" => Ok(Self::Open),
            "in_progress" | "in-progress" | "progress" | "active" => Ok(Self::InProgress),
            "blocked" => Ok(Self::Blocked),
            "closed" | "done" => Ok(Self::Closed),
            other => Err(format!(
                "Unknown bead status `{other}`. Use: open, in_progress, blocked, closed."
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::Blocked => "blocked",
            Self::Closed => "closed",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum DepKind {
    Blocks,
    ParentChild,
    Related,
    DiscoveredFrom,
}

impl DepKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "blocks" | "blocked_by" | "blocked-by" => Ok(Self::Blocks),
            "parent_child" | "parent-child" | "parent" | "child" => Ok(Self::ParentChild),
            "related" => Ok(Self::Related),
            "discovered_from" | "discovered-from" | "discovered" => Ok(Self::DiscoveredFrom),
            other => Err(format!(
                "Unknown dependency kind `{other}`. Use: blocks, parent_child, related, discovered_from."
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blocks => "blocks",
            Self::ParentChild => "parent_child",
            Self::Related => "related",
            Self::DiscoveredFrom => "discovered_from",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Dependency {
    pub target_id: String,
    pub kind: DepKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandoffRecord {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub from_role: String,
    #[serde(default)]
    pub to_role: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub note: String,
    pub at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bead {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub kind: BeadKind,
    pub status: BeadStatus,
    /// 0 = critical/urgent, 1 = high, 2 = normal, 3 = low, 4 = backlog
    pub priority: u8,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub deps: Vec<Dependency>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub handoffs: Vec<HandoffRecord>,
    #[serde(default)]
    pub close_summary: Option<String>,
    #[serde(default)]
    pub compacted: bool,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub closed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub key: String,
    pub fact: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentHook {
    pub agent: String,
    pub bead_id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub handoff_note: String,
    #[serde(default)]
    pub handed_off_from: Option<String>,
    pub pinned_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MailMessage {
    pub id: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub body: String,
    #[serde(default)]
    pub bead_id: Option<String>,
    #[serde(default)]
    pub acked: bool,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentIdentity {
    pub name: String,
    pub role: String,
    pub status: String,
    #[serde(default)]
    pub active_bead: Option<String>,
    #[serde(default)]
    pub completed_count: u64,
    pub last_seen_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateBeadInput {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub status: Option<BeadStatus>,
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    #[serde(default)]
    pub parent_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BeadsConfig {
    pub prefix: String,
    pub version: u32,
}

impl Default for BeadsConfig {
    fn default() -> Self {
        Self {
            prefix: "vb".to_string(),
            version: 1,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateBeadInput {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_kind")]
    pub kind: BeadKind,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub blocked_by: Vec<String>,
}

fn default_kind() -> BeadKind {
    BeadKind::Task
}

fn default_priority() -> u8 {
    2
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MoleculeStepSpec {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_kind")]
    pub kind: BeadKind,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default)]
    pub after: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MoleculeTemplate {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub steps: Vec<MoleculeStepSpec>,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

fn beads_dir(workspace: &Path) -> PathBuf {
    if let Some(root) = std::env::var_os("VELUM_BEADS_ROOT").filter(|v| !v.is_empty()) {
        return PathBuf::from(root).join(BEADS_DIR);
    }
    // Only linked git worktrees have `.git` as a file pointing to the main repo;
    // avoid spawning `git rev-parse` on every beads operation for normal repos.
    if workspace.join(".git").is_file() {
        if let Some(common_root) = crate::worktrees::resolve_git_common_root(workspace) {
            let same_root = match (fs::canonicalize(&common_root), fs::canonicalize(workspace)) {
                (Ok(a), Ok(b)) => a == b,
                _ => common_root == workspace,
            };
            if !same_root {
                let common_beads = common_root.join(BEADS_DIR);
                if common_beads.exists() {
                    return common_beads;
                }
            }
        }
    }
    workspace.join(BEADS_DIR)
}

fn config_path(workspace: &Path) -> PathBuf {
    beads_dir(workspace).join(CONFIG_JSON)
}

fn beads_jsonl_path(workspace: &Path) -> PathBuf {
    beads_dir(workspace).join(BEADS_JSONL)
}

fn memory_jsonl_path(workspace: &Path) -> PathBuf {
    beads_dir(workspace).join(MEMORY_JSONL)
}

fn hooks_json_path(workspace: &Path) -> PathBuf {
    beads_dir(workspace).join(HOOKS_JSON)
}

fn mail_jsonl_path(workspace: &Path) -> PathBuf {
    beads_dir(workspace).join(MAIL_JSONL)
}

fn agents_json_path(workspace: &Path) -> PathBuf {
    beads_dir(workspace).join(AGENTS_JSON)
}

fn cache_db_path(workspace: &Path) -> PathBuf {
    beads_dir(workspace).join(CACHE_DB)
}

fn sanitize_prefix(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    if cleaned.is_empty() {
        "vb".to_string()
    } else {
        cleaned
    }
}

fn load_config(workspace: &Path) -> BeadsConfig {
    let path = config_path(workspace);
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<BeadsConfig>(&raw).ok())
        .unwrap_or_default()
}

fn read_beads_unlocked(workspace: &Path) -> Result<Vec<Bead>, String> {
    let path = beads_jsonl_path(workspace);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("Failed to read beads.jsonl: {e}"))?;
    let mut out = Vec::new();
    for (line_no, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let bead: Bead = serde_json::from_str(trimmed)
            .map_err(|e| format!("Invalid JSON in beads.jsonl line {}: {e}", line_no + 1))?;
        out.push(bead);
    }
    Ok(out)
}

fn write_beads_unlocked(workspace: &Path, beads: &mut [Bead]) -> Result<(), String> {
    beads.sort_by(|a, b| a.id.cmp(&b.id));
    let mut buf = String::new();
    for bead in beads.iter() {
        let line = serde_json::to_string(bead).map_err(|e| e.to_string())?;
        buf.push_str(&line);
        buf.push('\n');
    }
    // SQLite FTS cache (`cache.db`) is hydrated lazily by `search_fts` (and explicit
    // `init`/`reconcile_jsonl`), avoiding synchronous SQLite WAL churn on every mutation.
    crate::storage::write_bytes(&beads_jsonl_path(workspace), buf.as_bytes())
}

fn read_memories_unlocked(workspace: &Path) -> Result<Vec<MemoryEntry>, String> {
    let path = memory_jsonl_path(workspace);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("Failed to read memory.jsonl: {e}"))?;
    let mut out = Vec::new();
    for (line_no, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let entry: MemoryEntry = serde_json::from_str(trimmed)
            .map_err(|e| format!("Invalid JSON in memory.jsonl line {}: {e}", line_no + 1))?;
        out.push(entry);
    }
    Ok(out)
}

fn write_memories_unlocked(workspace: &Path, items: &mut [MemoryEntry]) -> Result<(), String> {
    items.sort_by(|a, b| a.key.cmp(&b.key));
    let mut buf = String::new();
    for item in items.iter() {
        let line = serde_json::to_string(item).map_err(|e| e.to_string())?;
        buf.push_str(&line);
        buf.push('\n');
    }
    crate::storage::write_bytes(&memory_jsonl_path(workspace), buf.as_bytes())
}

fn read_hooks_unlocked(workspace: &Path) -> Result<BTreeMap<String, AgentHook>, String> {
    let path = hooks_json_path(workspace);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("Failed to read hooks.json: {e}"))?;
    serde_json::from_str::<BTreeMap<String, AgentHook>>(&raw)
        .map_err(|e| format!("Invalid hooks.json: {e}"))
}

fn write_hooks_unlocked(
    workspace: &Path,
    hooks: &BTreeMap<String, AgentHook>,
) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(hooks).map_err(|e| e.to_string())?;
    crate::storage::write_bytes(&hooks_json_path(workspace), raw.as_bytes())
}

fn read_mail_unlocked(workspace: &Path) -> Result<Vec<MailMessage>, String> {
    let path = mail_jsonl_path(workspace);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("Failed to read mail.jsonl: {e}"))?;
    let mut out = Vec::new();
    for (line_no, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: MailMessage = serde_json::from_str(trimmed)
            .map_err(|e| format!("Invalid JSON in mail.jsonl line {}: {e}", line_no + 1))?;
        out.push(msg);
    }
    Ok(out)
}

fn write_mail_unlocked(workspace: &Path, msgs: &mut [MailMessage]) -> Result<(), String> {
    msgs.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut buf = String::new();
    for m in msgs.iter() {
        let line = serde_json::to_string(m).map_err(|e| e.to_string())?;
        buf.push_str(&line);
        buf.push('\n');
    }
    crate::storage::write_bytes(&mail_jsonl_path(workspace), buf.as_bytes())
}

fn read_agents_unlocked(workspace: &Path) -> Result<BTreeMap<String, AgentIdentity>, String> {
    let path = agents_json_path(workspace);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("Failed to read agents.json: {e}"))?;
    serde_json::from_str::<BTreeMap<String, AgentIdentity>>(&raw)
        .map_err(|e| format!("Invalid agents.json: {e}"))
}

fn write_agents_unlocked(
    workspace: &Path,
    agents: &BTreeMap<String, AgentIdentity>,
) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(agents).map_err(|e| e.to_string())?;
    crate::storage::write_bytes(&agents_json_path(workspace), raw.as_bytes())
}

fn touch_agent_unlocked(
    workspace: &Path,
    name: &str,
    role: Option<&str>,
    status: &str,
    active_bead: Option<Option<String>>,
    inc_completed: bool,
) {
    let clean = name.trim();
    if clean.is_empty() {
        return;
    }
    let Ok(mut agents) = read_agents_unlocked(workspace) else {
        return;
    };
    let entry = agents
        .entry(clean.to_string())
        .or_insert_with(|| AgentIdentity {
            name: clean.to_string(),
            role: role.unwrap_or("polecat").trim().to_string(),
            status: status.to_string(),
            active_bead: None,
            completed_count: 0,
            last_seen_at: now_iso(),
        });
    if let Some(r) = role.map(str::trim).filter(|s| !s.is_empty()) {
        entry.role = r.to_string();
    }
    entry.status = status.to_string();
    if let Some(ab) = active_bead {
        entry.active_bead = ab;
    }
    if inc_completed {
        entry.completed_count += 1;
    }
    entry.last_seen_at = now_iso();
    let _ = write_agents_unlocked(workspace, &agents);
}

fn clear_agents_for_bead_unlocked(
    workspace: &Path,
    bead_id: &str,
    completed_assignee: Option<&str>,
    extra_agents: &[String],
) {
    let Ok(mut agents) = read_agents_unlocked(workspace) else {
        return;
    };
    let now = now_iso();
    let mut changed = false;

    let completed_clean = completed_assignee.map(str::trim).filter(|s| !s.is_empty());
    if let Some(assignee) = completed_clean {
        let entry = agents
            .entry(assignee.to_string())
            .or_insert_with(|| AgentIdentity {
                name: assignee.to_string(),
                role: "polecat".to_string(),
                status: "idle".to_string(),
                active_bead: None,
                completed_count: 0,
                last_seen_at: now.clone(),
            });
        entry.status = "idle".to_string();
        entry.active_bead = None;
        entry.completed_count += 1;
        entry.last_seen_at = now.clone();
        changed = true;
    }

    for name in extra_agents {
        let clean = name.trim();
        if clean.is_empty() || completed_clean == Some(clean) {
            continue;
        }
        if let Some(entry) = agents.get_mut(clean) {
            entry.status = "idle".to_string();
            if entry.active_bead.as_deref() == Some(bead_id) {
                entry.active_bead = None;
            }
            entry.last_seen_at = now.clone();
            changed = true;
        }
    }

    for (name, entry) in &mut agents {
        if completed_clean == Some(name.as_str()) {
            continue;
        }
        if entry.active_bead.as_deref() == Some(bead_id) {
            entry.status = "idle".to_string();
            entry.active_bead = None;
            entry.last_seen_at = now.clone();
            changed = true;
        }
    }

    if changed {
        let _ = write_agents_unlocked(workspace, &agents);
    }
}

fn jsonl_digest(workspace: &Path) -> String {
    let bytes = fs::read(beads_jsonl_path(workspace)).unwrap_or_default();
    let hash = Sha256::digest(&bytes);
    format!("{hash:x}")
}

fn open_cache_db(workspace: &Path) -> Result<Connection, String> {
    let dir = beads_dir(workspace);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let conn = Connection::open(cache_db_path(workspace)).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS meta (
             key TEXT PRIMARY KEY,
             val TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS beads (
             id TEXT PRIMARY KEY,
             title TEXT NOT NULL,
             description TEXT NOT NULL,
             kind TEXT NOT NULL,
             status TEXT NOT NULL,
             priority INTEGER NOT NULL,
             parent_id TEXT,
             assignee TEXT,
             labels_json TEXT NOT NULL,
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS deps (
             src_id TEXT NOT NULL,
             target_id TEXT NOT NULL,
             kind TEXT NOT NULL,
             PRIMARY KEY (src_id, target_id, kind)
         );
         CREATE VIRTUAL TABLE IF NOT EXISTS beads_fts USING fts5(
             id UNINDEXED,
             title,
             description,
             labels
         );
         CREATE INDEX IF NOT EXISTS idx_beads_status_prio ON beads (status, priority, created_at);
         CREATE INDEX IF NOT EXISTS idx_deps_target ON deps (target_id, kind);",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn rebuild_sqlite_cache(workspace: &Path, beads: &[Bead]) -> Result<(), String> {
    let mut conn = open_cache_db(workspace)?;
    let digest = jsonl_digest(workspace);
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM deps", [])
        .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM beads", [])
        .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM beads_fts", [])
        .map_err(|e| e.to_string())?;
    for b in beads {
        let labels_json = serde_json::to_string(&b.labels).unwrap_or_else(|_| "[]".into());
        let labels_text = b.labels.join(" ");
        tx.execute(
            "INSERT INTO beads (
                id, title, description, kind, status, priority,
                parent_id, assignee, labels_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                b.id,
                b.title,
                b.description,
                b.kind.as_str(),
                b.status.as_str(),
                i64::from(b.priority),
                b.parent_id,
                b.assignee,
                labels_json,
                b.created_at,
                b.updated_at
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO beads_fts (id, title, description, labels) VALUES (?1, ?2, ?3, ?4)",
            params![b.id, b.title, b.description, labels_text],
        )
        .map_err(|e| e.to_string())?;
        for dep in &b.deps {
            tx.execute(
                "INSERT OR IGNORE INTO deps (src_id, target_id, kind) VALUES (?1, ?2, ?3)",
                params![b.id, dep.target_id, dep.kind.as_str()],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO meta (key, val) VALUES ('jsonl_sha256', ?1)",
        params![digest],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

fn ensure_cache_hydrated(workspace: &Path, beads: &[Bead]) {
    let Ok(conn) = open_cache_db(workspace) else {
        return;
    };
    let digest = jsonl_digest(workspace);
    let cached: Option<String> = conn
        .query_row(
            "SELECT val FROM meta WHERE key = 'jsonl_sha256'",
            [],
            |row| row.get(0),
        )
        .ok();
    if cached.as_deref() != Some(digest.as_str()) {
        let _ = rebuild_sqlite_cache(workspace, beads);
    }
}

fn generate_hash_id(prefix: &str, title: &str, existing: &HashSet<String>) -> String {
    for attempt in 0u32..64 {
        let mut hasher = Sha256::new();
        hasher.update(title.as_bytes());
        hasher.update(b":");
        hasher.update(uuid::Uuid::new_v4().as_bytes());
        hasher.update(attempt.to_le_bytes());
        let digest = hasher.finalize();
        let hex = format!("{:02x}{:02x}", digest[0], digest[1]);
        let candidate = format!("{prefix}-{hex}");
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    let fallback = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}-{}", &fallback[..6])
}

fn generate_child_id(parent_id: &str, existing: &HashSet<String>) -> String {
    let mut seq = 1usize;
    loop {
        let candidate = format!("{parent_id}.{seq}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        seq += 1;
    }
}

fn ensure_initialized_unlocked(
    workspace: &Path,
    prefix: Option<&str>,
) -> Result<BeadsConfig, String> {
    let dir = beads_dir(workspace);
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create .beads directory: {e}"))?;

    let gitignore = dir.join(".gitignore");
    if !gitignore.is_file() {
        let content = "# Local SQLite read cache (rebuilt automatically from beads.jsonl)\ncache.db\ncache.db-shm\ncache.db-wal\n*.tmp\nworktrees/\n";
        fs::write(&gitignore, content).map_err(|e| e.to_string())?;
    } else if let Ok(existing) = fs::read_to_string(&gitignore) {
        let has_worktrees = existing.lines().any(|line| {
            matches!(
                line.trim(),
                "worktrees" | "worktrees/" | "/worktrees" | "/worktrees/"
            )
        });
        if !has_worktrees {
            let mut updated = existing;
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str("worktrees/\n");
            let _ = fs::write(&gitignore, updated);
        }
    }

    let cfg_path = config_path(workspace);
    let cfg = if cfg_path.is_file() {
        let mut loaded = load_config(workspace);
        if let Some(p) = prefix {
            loaded.prefix = sanitize_prefix(p);
            let raw = serde_json::to_string_pretty(&loaded).map_err(|e| e.to_string())?;
            crate::storage::write_bytes(&cfg_path, raw.as_bytes())?;
        }
        loaded
    } else {
        let fresh = BeadsConfig {
            prefix: sanitize_prefix(prefix.unwrap_or("vb")),
            version: 1,
        };
        let raw = serde_json::to_string_pretty(&fresh).map_err(|e| e.to_string())?;
        crate::storage::write_bytes(&cfg_path, raw.as_bytes())?;
        fresh
    };

    if !beads_jsonl_path(workspace).is_file() {
        crate::storage::write_bytes(&beads_jsonl_path(workspace), b"")?;
    }
    if !memory_jsonl_path(workspace).is_file() {
        crate::storage::write_bytes(&memory_jsonl_path(workspace), b"")?;
    }
    if !hooks_json_path(workspace).is_file() {
        crate::storage::write_bytes(&hooks_json_path(workspace), b"{}\n")?;
    }
    if !mail_jsonl_path(workspace).is_file() {
        crate::storage::write_bytes(&mail_jsonl_path(workspace), b"")?;
    }
    if !agents_json_path(workspace).is_file() {
        crate::storage::write_bytes(&agents_json_path(workspace), b"{}\n")?;
    }
    Ok(cfg)
}

/// Detect whether adding a directed edge `src -> target` (for `Blocks` or `ParentChild`)
/// creates a cycle in the graph.
fn creates_cycle(beads: &[Bead], src: &str, target: &str) -> bool {
    if src == target {
        return true;
    }
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for b in beads {
        for dep in &b.deps {
            if matches!(dep.kind, DepKind::Blocks | DepKind::ParentChild) {
                adj.entry(b.id.as_str())
                    .or_default()
                    .push(dep.target_id.as_str());
            }
        }
    }
    // Check if `src` is already reachable starting from `target`
    let mut stack = vec![target];
    let mut visited = HashSet::new();
    while let Some(node) = stack.pop() {
        if node == src {
            return true;
        }
        if !visited.insert(node) {
            continue;
        }
        if let Some(nexts) = adj.get(node) {
            for n in nexts {
                stack.push(n);
            }
        }
    }
    false
}

/// Returns IDs of open/unclosed beads that directly block `bead` (via `DepKind::Blocks`).
fn active_blockers(bead: &Bead, by_id: &HashMap<&str, &Bead>) -> Vec<String> {
    let mut blockers = Vec::new();
    for dep in &bead.deps {
        if dep.kind == DepKind::Blocks {
            if let Some(target) = by_id.get(dep.target_id.as_str()) {
                if target.status != BeadStatus::Closed {
                    blockers.push(target.id.clone());
                }
            }
        }
    }
    blockers
}

/// Initialize `.beads/` inside `workspace`, creating JSONL storage, `.gitignore`, and SQLite cache.
pub fn init(workspace: &Path, prefix: Option<&str>) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cfg = ensure_initialized_unlocked(workspace, prefix)?;
    let beads = read_beads_unlocked(workspace)?;
    let _ = rebuild_sqlite_cache(workspace, &beads);
    Ok(json!({
        "ok": true,
        "beads_dir": beads_dir(workspace).display().to_string(),
        "prefix": cfg.prefix,
        "count": beads.len(),
    }))
}

/// Create a new bead with collision-resistant hash ID (or hierarchical child ID if `parent_id` set).
pub fn create_bead(workspace: &Path, input: CreateBeadInput) -> Result<Bead, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cfg = ensure_initialized_unlocked(workspace, None)?;
    let mut beads = read_beads_unlocked(workspace)?;
    let bead = append_bead(&mut beads, &cfg, input)?;
    write_beads_unlocked(workspace, &mut beads)?;
    Ok(bead)
}

// Stage the entire delegation before publishing any child to the ready queue.
pub(crate) fn stage_handoffs(
    workspace: &Path,
    source: &str,
    tasks: Vec<(CreateBeadInput, String, Vec<usize>)>,
) -> Result<(), String> {
    let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let cfg = load_config(workspace);
    let mut beads = read_beads_unlocked(workspace)?;
    if beads.iter().any(|b| {
        b.parent_id.as_deref() == Some(source) && b.labels.iter().any(|l| l == "convoy-handoff")
    }) {
        return Err("Delegation already staged. Review existing handoffs before retrying.".into());
    }
    let mut ids: Vec<String> = Vec::new();
    for (mut input, provider, after) in tasks {
        for idx in after {
            input
                .blocked_by
                .push(ids.get(idx).ok_or("Invalid handoff dependency")?.clone());
        }
        let child = append_bead(&mut beads, &cfg, input)?;
        ids.push(child.id);
        beads.last_mut().unwrap().assignee = Some(provider);
    }
    write_beads_unlocked(workspace, &mut beads)
}

fn append_bead(
    beads: &mut Vec<Bead>,
    cfg: &BeadsConfig,
    input: CreateBeadInput,
) -> Result<Bead, String> {
    let title = input.title.trim().to_owned();
    if title.is_empty() || title.chars().count() > 200 {
        return Err("Bead title must be 1..=200 characters.".into());
    }
    let existing: HashSet<String> = beads.iter().map(|b| b.id.clone()).collect();

    if let Some(parent) = &input.parent_id {
        if !existing.contains(parent) {
            return Err(format!("Parent bead `{parent}` not found."));
        }
    }
    for blocker in &input.blocked_by {
        if !existing.contains(blocker) {
            return Err(format!("Blocker bead `{blocker}` not found."));
        }
    }

    let id = match &input.parent_id {
        Some(parent) => generate_child_id(parent, &existing),
        None => generate_hash_id(&cfg.prefix, &title, &existing),
    };
    let now = now_iso();
    let mut deps = Vec::new();
    if let Some(parent) = &input.parent_id {
        deps.push(Dependency {
            target_id: parent.clone(),
            kind: DepKind::ParentChild,
        });
    }
    for blocker in &input.blocked_by {
        if blocker != &id {
            deps.push(Dependency {
                target_id: blocker.clone(),
                kind: DepKind::Blocks,
            });
        }
    }
    let mut labels: Vec<String> = input
        .labels
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    labels.sort();
    labels.dedup();

    let bead = Bead {
        id,
        title,
        description: input.description.trim().to_string(),
        kind: input.kind,
        status: BeadStatus::Open,
        priority: input.priority.min(4),
        parent_id: input.parent_id,
        assignee: None,
        labels,
        deps,
        notes: Vec::new(),
        handoffs: Vec::new(),
        close_summary: None,
        compacted: false,
        created_at: now.clone(),
        updated_at: now,
        closed_at: None,
    };
    beads.push(bead.clone());
    Ok(bead)
}

fn add_dependency_in_memory(
    beads: &mut [Bead],
    bead_id: &str,
    target_id: &str,
    kind: DepKind,
) -> Result<Bead, String> {
    let has_src = beads.iter().any(|b| b.id == bead_id);
    let has_tgt = beads.iter().any(|b| b.id == target_id);
    if !has_src {
        return Err(format!("Bead `{bead_id}` not found."));
    }
    if !has_tgt {
        return Err(format!("Target bead `{target_id}` not found."));
    }
    if matches!(kind, DepKind::Blocks | DepKind::ParentChild)
        && creates_cycle(beads, bead_id, target_id)
    {
        return Err(format!(
            "Dependency cycle detected: `{bead_id}` -> `{target_id}` would deadlock the graph."
        ));
    }

    let now = now_iso();
    let bead = beads
        .iter_mut()
        .find(|b| b.id == bead_id)
        .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
    let dep = Dependency {
        target_id: target_id.to_string(),
        kind: kind.clone(),
    };
    if !bead.deps.contains(&dep) {
        bead.deps.push(dep);
    }
    if kind == DepKind::ParentChild && bead.parent_id.is_none() {
        bead.parent_id = Some(target_id.to_string());
    }
    bead.updated_at = now;
    Ok(bead.clone())
}

/// Add a typed dependency edge `bead_id -> target_id` (rejecting cycles on blocking/parent edges).
pub fn add_dependency(
    workspace: &Path,
    bead_id: &str,
    target_id: &str,
    kind: DepKind,
) -> Result<Bead, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let updated = add_dependency_in_memory(&mut beads, bead_id, target_id, kind)?;
    write_beads_unlocked(workspace, &mut beads)?;
    Ok(updated)
}

/// Atomically claim an open bead for `agent`. Fails if already claimed by another agent or blocked.
pub fn claim_bead(workspace: &Path, bead_id: &str, agent: &str) -> Result<Bead, String> {
    let agent = agent.trim();
    if agent.is_empty() {
        return Err("Agent identity is required to claim a bead.".into());
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    {
        let by_id: HashMap<&str, &Bead> = beads.iter().map(|b| (b.id.as_str(), b)).collect();
        let target = by_id
            .get(bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        if target.status == BeadStatus::Closed {
            return Err(format!("Bead `{bead_id}` is already closed."));
        }
        if target.status == BeadStatus::InProgress
            && target.assignee.as_deref().is_some_and(|a| a != agent)
        {
            return Err(format!(
                "Bead `{bead_id}` is already claimed by `{}`.",
                target.assignee.as_deref().unwrap_or("unknown")
            ));
        }
        let blockers = active_blockers(target, &by_id);
        if !blockers.is_empty() {
            return Err(format!(
                "Bead `{bead_id}` is blocked by: {}.",
                blockers.join(", ")
            ));
        }
    }
    let now = now_iso();
    let claimed = {
        let bead = beads
            .iter_mut()
            .find(|b| b.id == bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        bead.status = BeadStatus::InProgress;
        bead.assignee = Some(agent.to_string());
        bead.updated_at = now;
        bead.clone()
    };
    write_beads_unlocked(workspace, &mut beads)?;
    touch_agent_unlocked(
        workspace,
        agent,
        None,
        "working",
        Some(Some(bead_id.to_string())),
        false,
    );
    Ok(claimed)
}

/// Release a claimed bead back to `open` and clear any GUPP hooks pointing to it.
pub fn release_bead(workspace: &Path, bead_id: &str) -> Result<Bead, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let now = now_iso();
    let (updated, prev_assignee) = {
        let bead = beads
            .iter_mut()
            .find(|b| b.id == bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        if bead.status == BeadStatus::Closed {
            return Err(format!("Cannot release closed bead `{bead_id}`."));
        }
        let prev = bead.assignee.clone();
        bead.status = BeadStatus::Open;
        bead.assignee = None;
        bead.updated_at = now;
        (bead.clone(), prev)
    };
    write_beads_unlocked(workspace, &mut beads)?;
    let mut hooks = read_hooks_unlocked(workspace)?;
    let mut removed_hook_agents: Vec<String> = hooks
        .iter()
        .filter(|(_, h)| h.bead_id == bead_id)
        .map(|(k, _)| k.clone())
        .collect();
    if !removed_hook_agents.is_empty() {
        hooks.retain(|_, h| h.bead_id != bead_id);
        let _ = write_hooks_unlocked(workspace, &hooks);
    }
    if let Some(agent_name) = prev_assignee {
        removed_hook_agents.push(agent_name);
    }
    clear_agents_for_bead_unlocked(workspace, bead_id, None, &removed_hook_agents);
    Ok(updated)
}

/// Append a progress/audit note to a bead.
pub fn add_note(workspace: &Path, bead_id: &str, note: &str) -> Result<Bead, String> {
    let clean = note.trim();
    if clean.is_empty() {
        return Err("Note cannot be empty.".into());
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let now = now_iso();
    let updated = {
        let bead = beads
            .iter_mut()
            .find(|b| b.id == bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        bead.notes.push(format!("[{now}] {clean}"));
        bead.updated_at = now;
        bead.clone()
    };
    write_beads_unlocked(workspace, &mut beads)?;
    Ok(updated)
}

/// Close a bead (or burn it completely if `burn == true` and it is an ephemeral `Wisp`).
/// Also clears any Gas Town GUPP hooks pointing to this bead.
pub fn close_bead(
    workspace: &Path,
    bead_id: &str,
    summary: Option<&str>,
    burn: bool,
) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let idx = beads
        .iter()
        .position(|b| b.id == bead_id)
        .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;

    let prev_assignee = beads[idx].assignee.clone();
    let is_wisp = beads[idx].kind == BeadKind::Wisp;
    let should_burn = burn && is_wisp;
    let result = if should_burn {
        let removed = beads.remove(idx);
        // Strip dangling edges pointing to burned wisp
        for b in &mut beads {
            b.deps.retain(|d| d.target_id != bead_id);
        }
        json!({
            "ok": true,
            "burned": true,
            "id": removed.id,
            "title": removed.title,
        })
    } else {
        let now = now_iso();
        let b = &mut beads[idx];
        b.status = BeadStatus::Closed;
        b.close_summary = summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        b.closed_at = Some(now.clone());
        b.updated_at = now;
        serde_json::to_value(b.clone()).map_err(|e| e.to_string())?
    };
    write_beads_unlocked(workspace, &mut beads)?;

    // Clear any hooks pinned to the closed/burned bead and sync roster entries
    let mut hooks = read_hooks_unlocked(workspace)?;
    let removed_hook_agents: Vec<String> = hooks
        .iter()
        .filter(|(_, h)| h.bead_id == bead_id)
        .map(|(k, _)| k.clone())
        .collect();
    if !removed_hook_agents.is_empty() {
        hooks.retain(|_, h| h.bead_id != bead_id);
        let _ = write_hooks_unlocked(workspace, &hooks);
    }
    clear_agents_for_bead_unlocked(
        workspace,
        bead_id,
        prev_assignee.as_deref(),
        &removed_hook_agents,
    );

    Ok(result)
}

/// Return all beads matching optional status/kind/query filters.
pub fn list_beads(
    workspace: &Path,
    status: Option<BeadStatus>,
    kind: Option<BeadKind>,
    query: Option<&str>,
) -> Result<Vec<Bead>, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let beads = read_beads_unlocked(workspace)?;
    let q = query
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut filtered: Vec<Bead> = beads
        .into_iter()
        .filter(|b| status.as_ref().is_none_or(|st| &b.status == st))
        .filter(|b| kind.as_ref().is_none_or(|k| &b.kind == k))
        .filter(|b| {
            q.as_ref().is_none_or(|needle| {
                b.id.to_ascii_lowercase().contains(needle)
                    || b.title.to_ascii_lowercase().contains(needle)
                    || b.description.to_ascii_lowercase().contains(needle)
                    || b.labels.iter().any(|l| l.contains(needle))
            })
        })
        .collect();
    filtered.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
    Ok(filtered)
}

/// Deterministic `bd ready` work queue: returns all `Open` beads with zero unresolved
/// `Blocks` dependencies, sorted by `(priority ASC, created_at ASC)`.
pub fn ready_beads(workspace: &Path, limit: usize) -> Result<Vec<Bead>, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let beads = read_beads_unlocked(workspace)?;
    let by_id: HashMap<&str, &Bead> = beads.iter().map(|b| (b.id.as_str(), b)).collect();

    let mut ready: Vec<Bead> = beads
        .iter()
        .filter(|b| b.status == BeadStatus::Open)
        .filter(|b| active_blockers(b, &by_id).is_empty())
        .cloned()
        .collect();
    ready.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
    if limit > 0 && ready.len() > limit {
        ready.truncate(limit);
    }
    Ok(ready)
}

/// Detailed view of a single bead including active blockers, unblocks-downstream IDs, and child rollup.
pub fn show_bead(workspace: &Path, bead_id: &str) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let beads = read_beads_unlocked(workspace)?;
    let by_id: HashMap<&str, &Bead> = beads.iter().map(|b| (b.id.as_str(), b)).collect();
    let bead = by_id
        .get(bead_id)
        .copied()
        .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
    let blockers = active_blockers(bead, &by_id);
    let unblocks: Vec<String> = beads
        .iter()
        .filter(|other| {
            other
                .deps
                .iter()
                .any(|d| d.kind == DepKind::Blocks && d.target_id == bead_id)
        })
        .map(|other| other.id.clone())
        .collect();
    let children: Vec<Value> = beads
        .iter()
        .filter(|other| other.parent_id.as_deref() == Some(bead_id))
        .map(|c| {
            json!({
                "id": c.id,
                "title": c.title,
                "status": c.status,
                "priority": c.priority,
                "assignee": c.assignee,
            })
        })
        .collect();
    let closed_children = beads
        .iter()
        .filter(|other| {
            other.parent_id.as_deref() == Some(bead_id) && other.status == BeadStatus::Closed
        })
        .count();
    Ok(json!({
        "bead": bead,
        "ready": bead.status == BeadStatus::Open && blockers.is_empty(),
        "active_blockers": blockers,
        "unblocks": unblocks,
        "children": children,
        "children_done": closed_children,
        "children_total": children.len(),
    }))
}

fn is_container_kind(kind: &BeadKind) -> bool {
    matches!(kind, BeadKind::Convoy | BeadKind::Epic | BeadKind::Molecule)
}

fn derive_gas_town_role(agent: &str) -> String {
    let norm = agent.trim().to_ascii_lowercase();
    match norm.as_str() {
        "mayor" | "orchestrator" => "mayor".into(),
        "architect" | "specialist" => "architect".into(),
        "witness" => "witness".into(),
        "refinery" => "refinery".into(),
        "polecat" | "workhorse" => "polecat".into(),
        _ => crate::beads_policy::role_for_agent(
            &norm,
            &crate::beads_policy::BeadsTriadConfig::default(),
        )
        .gas_town_role()
        .to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn handoff_bead_inner(
    workspace: &Path,
    id: &str,
    from_agent: Option<&str>,
    to_agent: &str,
    to_role: Option<&str>,
    handoff_note: &str,
    reason: &str,
    pin_target: bool,
    send_mail: bool,
    preserve_unclaimed: bool,
    require_from_hook: bool,
    reject_target_conflict: bool,
) -> Result<Bead, String> {
    let to_norm = to_agent.trim().to_ascii_lowercase();
    if to_norm.is_empty() {
        return Err("Target agent identity is required for handoff.".into());
    }
    let from_opt = from_agent
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if require_from_hook && from_opt.is_none() {
        return Err("Missing agent identity.".into());
    }

    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ensure_initialized_unlocked(workspace, None)?;

    let mut hooks = read_hooks_unlocked(workspace)?;
    let mut beads = read_beads_unlocked(workspace)?;
    let agents = read_agents_unlocked(workspace)?;

    if require_from_hook {
        let from_req = from_opt.as_deref().unwrap_or("");
        let has_matching_hook = hooks
            .iter()
            .any(|(k, h)| k.eq_ignore_ascii_case(from_req) && h.bead_id == id);
        if !has_matching_hook {
            return Err(format!(
                "The pin for {from_req} changed. Refresh Beads first."
            ));
        }
    }

    if reject_target_conflict {
        if let Some((_, other)) = hooks
            .iter()
            .find(|(k, h)| k.eq_ignore_ascii_case(&to_norm) && h.bead_id != id)
        {
            return Err(format!(
                "{to_norm} is already pinned to {}. Unpin it before switching.",
                other.bead_id
            ));
        }
    }

    let bead_idx = beads
        .iter()
        .position(|b| b.id == id)
        .ok_or_else(|| format!("Bead `{id}` not found."))?;
    if beads[bead_idx].status == BeadStatus::Closed {
        return Err(format!("Cannot hand off closed bead `{id}`."));
    }

    if require_from_hook {
        let from_req = from_opt.as_deref().unwrap_or("");
        if let Some(owner) = beads[bead_idx].assignee.as_deref() {
            if !owner.eq_ignore_ascii_case(from_req) && !owner.eq_ignore_ascii_case(&to_norm) {
                return Err(format!("{id} belongs to {owner}."));
            }
        }
        if from_req == to_norm {
            return Ok(beads[bead_idx].clone());
        }
    }

    let prev_assignee = beads[bead_idx]
        .assignee
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let prev_hook_from_agent = from_opt.as_deref().and_then(|f| {
        hooks
            .iter()
            .find(|(k, h)| k.eq_ignore_ascii_case(f) && h.bead_id == id)
            .map(|(_, h)| h.clone())
    });
    let prev_hook_any =
        prev_hook_from_agent.or_else(|| hooks.values().find(|h| h.bead_id == id).cloned());

    let from_norm = from_opt
        .or_else(|| prev_assignee.clone())
        .or_else(|| {
            prev_hook_any
                .as_ref()
                .map(|h| h.agent.trim().to_ascii_lowercase())
        })
        .unwrap_or_else(|| "user".to_string());

    let from_role = prev_hook_any
        .as_ref()
        .map(|h| h.role.trim().to_string())
        .filter(|r| !r.is_empty())
        .or_else(|| {
            agents
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&from_norm))
                .map(|(_, a)| a.role.trim().to_string())
                .filter(|r| !r.is_empty())
        })
        .unwrap_or_else(|| {
            if from_norm == "user" {
                "user".to_string()
            } else {
                derive_gas_town_role(&from_norm)
            }
        });

    let derived_to_role = to_role
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| derive_gas_town_role(&to_norm));

    let clean_note = handoff_note.trim();
    let effective_note = if !clean_note.is_empty() {
        clean_note.to_string()
    } else {
        prev_hook_any
            .as_ref()
            .map(|h| h.handoff_note.trim().to_string())
            .unwrap_or_default()
    };
    let clean_reason = reason.trim().to_string();
    let now = now_iso();

    let original_hooks = hooks.clone();
    let mut removed_hook_agents: Vec<String> = hooks
        .iter()
        .filter(|(_, h)| h.bead_id == id)
        .map(|(k, _)| k.clone())
        .collect();
    hooks.retain(|_, h| h.bead_id != id);

    if pin_target {
        // Remove any prior differently-cased key for `to_norm`
        hooks.retain(|k, _| !k.eq_ignore_ascii_case(&to_norm));
        hooks.insert(
            to_norm.clone(),
            AgentHook {
                agent: to_norm.clone(),
                bead_id: id.to_string(),
                role: derived_to_role.clone(),
                branch: prev_hook_any.as_ref().and_then(|h| h.branch.clone()),
                worktree: prev_hook_any.as_ref().and_then(|h| h.worktree.clone()),
                handoff_note: effective_note.clone(),
                handed_off_from: Some(from_norm.clone()),
                pinned_at: now.clone(),
            },
        );
    }

    let bead_title = beads[bead_idx].title.clone();
    let updated_bead = {
        let bead = &mut beads[bead_idx];
        let should_assign = !preserve_unclaimed || bead.assignee.is_some();
        if should_assign {
            bead.assignee = Some(to_norm.clone());
            bead.status = if pin_target {
                BeadStatus::InProgress
            } else {
                BeadStatus::Open
            };
        }
        bead.handoffs.push(HandoffRecord {
            from: from_norm.clone(),
            to: to_norm.clone(),
            from_role,
            to_role: derived_to_role.clone(),
            reason: clean_reason.clone(),
            note: effective_note.clone(),
            at: now.clone(),
        });
        let audit_note = if !effective_note.is_empty() {
            format!("[{now}] Handoff {from_norm} -> {to_norm}: {effective_note}")
        } else if !clean_reason.is_empty() {
            format!("[{now}] Handoff {from_norm} -> {to_norm} ({clean_reason})")
        } else {
            format!("[{now}] Handoff {from_norm} -> {to_norm}")
        };
        bead.notes.push(audit_note);
        bead.updated_at = now.clone();
        bead.clone()
    };

    write_hooks_unlocked(workspace, &hooks)?;
    if let Err(err) = write_beads_unlocked(workspace, &mut beads) {
        write_hooks_unlocked(workspace, &original_hooks)
            .map_err(|rollback| format!("{err}. Hook rollback failed: {rollback}"))?;
        return Err(err);
    }

    if send_mail {
        let mut msgs = read_mail_unlocked(workspace)?;
        let id_hex = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let body = if !effective_note.is_empty() {
            effective_note.clone()
        } else if !clean_reason.is_empty() {
            format!("Handed off `{id}` ({bead_title}) [{clean_reason}].")
        } else {
            format!("Handed off `{id}` ({bead_title}).")
        };
        msgs.push(MailMessage {
            id: format!("mail-{id_hex}"),
            from: from_norm.clone(),
            to: to_norm.clone(),
            subject: format!("Handoff: {id}"),
            body,
            bead_id: Some(id.to_string()),
            acked: false,
            created_at: now.clone(),
        });
        let _ = write_mail_unlocked(workspace, &mut msgs);
    }

    if from_norm != to_norm && from_norm != "user" {
        removed_hook_agents.push(from_norm.clone());
    }
    if let Some(pa) = prev_assignee.filter(|pa| pa != &to_norm) {
        removed_hook_agents.push(pa);
    }
    clear_agents_for_bead_unlocked(workspace, id, None, &removed_hook_agents);
    if pin_target {
        touch_agent_unlocked(
            workspace,
            &to_norm,
            Some(&derived_to_role),
            "working",
            Some(Some(id.to_string())),
            false,
        );
    } else if let Ok(mut next_agents) = read_agents_unlocked(workspace) {
        // Ensure target agent exists in roster without clobbering unrelated active work.
        let entry = next_agents
            .entry(to_norm.clone())
            .or_insert_with(|| AgentIdentity {
                name: to_norm.clone(),
                role: derived_to_role.clone(),
                status: "idle".to_string(),
                active_bead: None,
                completed_count: 0,
                last_seen_at: now.clone(),
            });
        entry.role = derived_to_role;
        if entry.active_bead.as_deref() == Some(id) {
            entry.active_bead = None;
            entry.status = "idle".to_string();
        }
        entry.last_seen_at = now;
        let _ = write_agents_unlocked(workspace, &next_agents);
    }

    Ok(updated_bead)
}

/// First-class atomic Gas Town / Beads handoff primitive.
/// Transfers ownership, records structured handoff lineage & audit note, updates GUPP hooks,
/// optionally sends Gas Town mail to the receiving agent, updates the roster, and rebuilds cache.
#[allow(clippy::too_many_arguments)]
pub fn handoff_bead(
    workspace: &Path,
    id: &str,
    from_agent: Option<&str>,
    to_agent: &str,
    to_role: Option<&str>,
    handoff_note: &str,
    reason: &str,
    pin_target: bool,
    send_mail: bool,
) -> Result<Bead, String> {
    handoff_bead_inner(
        workspace,
        id,
        from_agent,
        to_agent,
        to_role,
        handoff_note,
        reason,
        pin_target,
        send_mail,
        false,
        false,
        false,
    )
}

/// Transfer only the pin that the caller saw, without stealing a different
/// task from the destination agent. A pin without a claim stays unclaimed.
pub fn handoff_chat_bead(workspace: &Path, id: &str, from: &str, to: &str) -> Result<(), String> {
    handoff_chat_bead_with_note(workspace, id, from, to, "")
}

/// Transfer a chat-pinned bead with an optional handoff note, preserving conflict checks
/// and unclaimed pin semantics while recording full handoff lineage.
pub fn handoff_chat_bead_with_note(
    workspace: &Path,
    id: &str,
    from: &str,
    to: &str,
    note: &str,
) -> Result<(), String> {
    if from.trim().is_empty() || to.trim().is_empty() {
        return Err("Missing agent identity.".into());
    }
    let send_mail = !note.trim().is_empty();
    handoff_bead_inner(
        workspace,
        id,
        Some(from),
        to,
        None,
        note,
        "chat_handoff",
        true,
        send_mail,
        true,
        true,
        true,
    )
    .map(|_| ())
}

/// Gas Town GUPP Hook: pin a bead + optional branch/worktree/handoff note to an agent identity.
pub fn pin_hook(
    workspace: &Path,
    agent: &str,
    bead_id: &str,
    role: Option<&str>,
    branch: Option<&str>,
    worktree: Option<&str>,
    handoff_note: Option<&str>,
) -> Result<AgentHook, String> {
    let agent = agent.trim();
    if agent.is_empty() {
        return Err("Agent name cannot be empty.".into());
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ensure_initialized_unlocked(workspace, None)?;
    let beads = read_beads_unlocked(workspace)?;
    let bead = beads
        .iter()
        .find(|b| b.id == bead_id)
        .ok_or_else(|| format!("Cannot pin hook: bead `{bead_id}` not found."))?;
    if bead.status == BeadStatus::Closed {
        return Err(format!(
            "Cannot pin hook: bead `{bead_id}` is already closed."
        ));
    }
    if bead.status == BeadStatus::InProgress
        && bead
            .assignee
            .as_deref()
            .is_some_and(|owner| !owner.eq_ignore_ascii_case(agent))
    {
        return Err(format!(
            "Cannot pin hook: bead `{bead_id}` is already claimed by `{}`.",
            bead.assignee.as_deref().unwrap_or("unknown")
        ));
    }
    let mut hooks = read_hooks_unlocked(workspace)?;
    let resolved_role = role
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| derive_gas_town_role(agent));
    let hook = AgentHook {
        agent: agent.to_string(),
        bead_id: bead_id.to_string(),
        role: resolved_role,
        branch: branch
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        worktree: worktree
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        handoff_note: handoff_note.unwrap_or("").trim().to_string(),
        handed_off_from: None,
        pinned_at: now_iso(),
    };
    hooks.insert(agent.to_string(), hook.clone());
    write_hooks_unlocked(workspace, &hooks)?;
    touch_agent_unlocked(
        workspace,
        agent,
        Some(hook.role.as_str()),
        "working",
        Some(Some(bead_id.to_string())),
        false,
    );
    Ok(hook)
}

/// Check an agent's Gas Town GUPP hook (returns the hook + pinned bead if present and active;
/// flags stale hooks pointing to missing or closed beads).
pub fn check_hook(workspace: &Path, agent: &str) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let hooks = read_hooks_unlocked(workspace)?;
    let beads = read_beads_unlocked(workspace)?;
    let clean = agent.trim();
    let hook_opt = hooks.get(clean).or_else(|| {
        hooks
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(clean))
            .map(|(_, v)| v)
    });
    if let Some(hook) = hook_opt {
        let bead = beads.iter().find(|b| b.id == hook.bead_id);
        let is_stale = bead.is_none() || bead.is_some_and(|b| b.status == BeadStatus::Closed);
        if is_stale {
            return Ok(json!({
                "has_work": false,
                "stale": true,
                "agent": clean,
                "stale_hook": hook,
                "bead": bead,
            }));
        }
        Ok(json!({
            "has_work": true,
            "gupp_directive": "GUPP: Work is pinned on your hook — resume and execute it before taking new tasks.",
            "hook": hook,
            "bead": bead,
        }))
    } else {
        Ok(json!({
            "has_work": false,
            "agent": clean,
        }))
    }
}

/// Clear an agent's GUPP hook and mark the agent idle in the roster.
pub fn clear_hook(workspace: &Path, agent: &str) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let clean = agent.trim();
    let mut hooks = read_hooks_unlocked(workspace)?;
    let removed = hooks.remove(clean).is_some();
    write_hooks_unlocked(workspace, &hooks)?;
    if removed && !clean.is_empty() {
        touch_agent_unlocked(workspace, clean, None, "idle", Some(None), false);
    }
    Ok(json!({ "ok": true, "agent": clean, "cleared": removed }))
}

/// List all active Gas Town hooks across the workspace.
pub fn list_hooks(workspace: &Path) -> Result<Vec<AgentHook>, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let hooks = read_hooks_unlocked(workspace)?;
    Ok(hooks.into_values().collect())
}

/// Store or update a durable project insight in `.beads/memory.jsonl` (`bd remember`).
pub fn remember(
    workspace: &Path,
    key: &str,
    fact: &str,
    tags: Vec<String>,
) -> Result<MemoryEntry, String> {
    let clean_key = key.trim().to_ascii_lowercase();
    let clean_fact = fact.trim().to_string();
    if clean_key.is_empty() || clean_fact.is_empty() {
        return Err("Both memory `key` and `fact` are required.".into());
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ensure_initialized_unlocked(workspace, None)?;
    let mut items = read_memories_unlocked(workspace)?;
    let mut norm_tags: Vec<String> = tags
        .into_iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    norm_tags.sort();
    norm_tags.dedup();
    let entry = MemoryEntry {
        key: clean_key.clone(),
        fact: clean_fact,
        tags: norm_tags,
        updated_at: now_iso(),
    };
    if let Some(slot) = items.iter_mut().find(|m| m.key == clean_key) {
        *slot = entry.clone();
    } else {
        items.push(entry.clone());
    }
    write_memories_unlocked(workspace, &mut items)?;
    Ok(entry)
}

/// Query durable memories (`bd recall`), matching all whitespace-separated terms across key, fact, and tags.
pub fn recall(workspace: &Path, query: Option<&str>) -> Result<Vec<MemoryEntry>, String> {
    recall_filtered(workspace, None, query)
}

/// Query durable memories filtered by optional exact `key` and/or multi-term `query`.
pub fn recall_filtered(
    workspace: &Path,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Vec<MemoryEntry>, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let items = read_memories_unlocked(workspace)?;
    let key_filter = key
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let terms: Vec<String> = query
        .map(|s| {
            s.split_whitespace()
                .map(|w| w.trim().to_ascii_lowercase())
                .filter(|w| !w.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(items
        .into_iter()
        .filter(|m| key_filter.as_ref().is_none_or(|k| &m.key == k))
        .filter(|m| {
            if terms.is_empty() {
                return true;
            }
            let fact_lc = m.fact.to_ascii_lowercase();
            terms.iter().all(|term| {
                m.key.contains(term)
                    || fact_lc.contains(term)
                    || m.tags.iter().any(|t| t.contains(term))
            })
        })
        .collect())
}

/// Remove a durable memory entry by `key`.
pub fn forget_memory(workspace: &Path, key: &str) -> Result<bool, String> {
    let clean_key = key.trim().to_ascii_lowercase();
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut items = read_memories_unlocked(workspace)?;
    let before = items.len();
    items.retain(|m| m.key != clean_key);
    let removed = items.len() != before;
    if removed {
        write_memories_unlocked(workspace, &mut items)?;
    }
    Ok(removed)
}

/// Built-in Gas Town Molecule templates for instant multi-step workflow pouring.
pub fn builtin_molecule(name: &str) -> Option<MoleculeTemplate> {
    match name.trim().to_ascii_lowercase().as_str() {
        "feature-delivery" | "feature" => Some(MoleculeTemplate {
            name: "feature-delivery".into(),
            description: "End-to-end feature design, implementation, verification & polish".into(),
            steps: vec![
                MoleculeStepSpec {
                    key: "spec".into(),
                    title: "Define architecture & interface contract".into(),
                    description: "Clarify data structures, edge cases, and acceptance tests."
                        .into(),
                    kind: BeadKind::Task,
                    priority: 1,
                    after: vec![],
                },
                MoleculeStepSpec {
                    key: "impl".into(),
                    title: "Implement core feature logic".into(),
                    description: "Write production code following the spec contract.".into(),
                    kind: BeadKind::Feature,
                    priority: 1,
                    after: vec!["spec".into()],
                },
                MoleculeStepSpec {
                    key: "test".into(),
                    title: "Write unit & integration tests".into(),
                    description: "Verify happy paths, failure modes, and regressions.".into(),
                    kind: BeadKind::Task,
                    priority: 1,
                    after: vec!["impl".into()],
                },
                MoleculeStepSpec {
                    key: "verify".into(),
                    title: "Run lint, format & final CI verification".into(),
                    description: "Confirm clean build, zero warnings, and passing tests.".into(),
                    kind: BeadKind::Wisp,
                    priority: 2,
                    after: vec!["test".into()],
                },
            ],
        }),
        "bugfix-triage" | "bugfix" => Some(MoleculeTemplate {
            name: "bugfix-triage".into(),
            description: "Reproduce, isolate root cause, patch, and regression-test a bug".into(),
            steps: vec![
                MoleculeStepSpec {
                    key: "repro".into(),
                    title: "Write minimal failing reproduction test".into(),
                    description: "Lock in the exact failure condition deterministically.".into(),
                    kind: BeadKind::Bug,
                    priority: 0,
                    after: vec![],
                },
                MoleculeStepSpec {
                    key: "fix".into(),
                    title: "Patch root cause cleanly".into(),
                    description: "Fix underlying bug without introducing side effects.".into(),
                    kind: BeadKind::Task,
                    priority: 0,
                    after: vec!["repro".into()],
                },
                MoleculeStepSpec {
                    key: "verify".into(),
                    title: "Verify regression suite passes".into(),
                    description: "Confirm repro test and full test suite are green.".into(),
                    kind: BeadKind::Wisp,
                    priority: 1,
                    after: vec!["fix".into()],
                },
            ],
        }),
        "3d-asset-forge" | "forge" => Some(MoleculeTemplate {
            name: "3d-asset-forge".into(),
            description: "Velum Forge software-first zero-token 3D asset production pipeline"
                .into(),
            steps: vec![
                MoleculeStepSpec {
                    key: "refs".into(),
                    title: "Stage 0 reference analysis & proportion sheet".into(),
                    description: "Extract silhouettes, depth/normal relief, and asset_spec dims."
                        .into(),
                    kind: BeadKind::Task,
                    priority: 1,
                    after: vec![],
                },
                MoleculeStepSpec {
                    key: "build".into(),
                    title: "Build parametric multi-part 3D geometry".into(),
                    description: "Create clean quad/beveled parts with live_preview snapshots."
                        .into(),
                    kind: BeadKind::Feature,
                    priority: 1,
                    after: vec!["refs".into()],
                },
                MoleculeStepSpec {
                    key: "autofit".into(),
                    title: "Zero-token autofit & software verification gate".into(),
                    description: "Run vforge autofit, autofix, and verify until gate_pass=true."
                        .into(),
                    kind: BeadKind::Task,
                    priority: 1,
                    after: vec!["build".into()],
                },
                MoleculeStepSpec {
                    key: "signoff".into(),
                    title: "Hybrid 1-card visual sign-off & PBR export".into(),
                    description: "Inspect single sign-off card, bake 2K PBR, export final GLB."
                        .into(),
                    kind: BeadKind::Wisp,
                    priority: 2,
                    after: vec!["autofit".into()],
                },
            ],
        }),
        "parallel-swarm" | "parallel" | "swarm" => Some(MoleculeTemplate {
            name: "parallel-swarm".into(),
            description: "Parallel fan-out workflow: contract -> concurrent backend + UI + tests -> verification".into(),
            steps: vec![
                MoleculeStepSpec {
                    key: "spec".into(),
                    title: "Define interfaces & parallel task boundaries".into(),
                    description: "Lock shared types, file ownership, and acceptance checks so parallel workers do not collide.".into(),
                    kind: BeadKind::Task,
                    priority: 1,
                    after: vec![],
                },
                MoleculeStepSpec {
                    key: "backend".into(),
                    title: "Implement core backend & data logic".into(),
                    description: "Build core logic and APIs in parallel with UI and test harnesses.".into(),
                    kind: BeadKind::Feature,
                    priority: 1,
                    after: vec!["spec".into()],
                },
                MoleculeStepSpec {
                    key: "frontend".into(),
                    title: "Build UI & interactive controls".into(),
                    description: "Implement UI views and user interactions concurrently with backend work.".into(),
                    kind: BeadKind::Feature,
                    priority: 1,
                    after: vec!["spec".into()],
                },
                MoleculeStepSpec {
                    key: "tests".into(),
                    title: "Author unit & integration test coverage".into(),
                    description: "Write automated tests covering happy paths, edge cases, and regressions.".into(),
                    kind: BeadKind::Task,
                    priority: 1,
                    after: vec!["spec".into()],
                },
                MoleculeStepSpec {
                    key: "verify".into(),
                    title: "Integrate, lint & verify full suite".into(),
                    description: "Confirm all parallel streams integrate cleanly with passing build, clippy, and tests.".into(),
                    kind: BeadKind::Wisp,
                    priority: 2,
                    after: vec!["backend".into(), "frontend".into(), "tests".into()],
                },
            ],
        }),
        _ => None,
    }
}

/// Pour a Molecule template into a connected Molecule root bead + hierarchical dependent child beads.
pub fn pour_molecule(
    workspace: &Path,
    template: &MoleculeTemplate,
    title: &str,
    priority: u8,
) -> Result<Value, String> {
    if template.steps.is_empty() {
        return Err("Molecule template must contain at least one step.".into());
    }
    let mut step_keys: HashSet<&str> = HashSet::new();
    for step in &template.steps {
        let key = step.key.trim();
        if key.is_empty() {
            return Err("Molecule step key cannot be empty.".into());
        }
        if !step_keys.insert(key) {
            return Err(format!("Duplicate molecule step key `{key}`."));
        }
    }
    for step in &template.steps {
        for req_key in &step.after {
            if !step_keys.contains(req_key.trim()) {
                return Err(format!(
                    "Molecule step `{}` references unknown dependency key `{req_key}`.",
                    step.key
                ));
            }
        }
    }

    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cfg = ensure_initialized_unlocked(workspace, None)?;
    let mut beads = read_beads_unlocked(workspace)?;

    let root = append_bead(
        &mut beads,
        &cfg,
        CreateBeadInput {
            title: title.to_string(),
            description: format!(
                "Molecule `{}`: {}",
                template.name,
                template.description.trim()
            ),
            kind: BeadKind::Molecule,
            priority: priority.min(4),
            parent_id: None,
            labels: vec!["molecule".into(), template.name.to_ascii_lowercase()],
            blocked_by: vec![],
        },
    )?;

    let mut key_to_id: HashMap<String, String> = HashMap::new();
    let mut steps_created = 0usize;
    for step in &template.steps {
        let child = append_bead(
            &mut beads,
            &cfg,
            CreateBeadInput {
                title: step.title.clone(),
                description: step.description.clone(),
                kind: step.kind.clone(),
                priority: step.priority.min(4),
                parent_id: Some(root.id.clone()),
                labels: vec![template.name.to_ascii_lowercase()],
                blocked_by: vec![],
            },
        )?;
        key_to_id.insert(step.key.trim().to_string(), child.id);
        steps_created += 1;
    }

    for step in &template.steps {
        let Some(child_id) = key_to_id.get(step.key.trim()) else {
            continue;
        };
        for req_key in &step.after {
            let blocker_id = key_to_id.get(req_key.trim()).ok_or_else(|| {
                format!(
                    "Molecule step `{}` references unknown dependency key `{req_key}`.",
                    step.key
                )
            })?;
            add_dependency_in_memory(&mut beads, child_id, blocker_id, DepKind::Blocks)?;
        }
    }

    write_beads_unlocked(workspace, &mut beads)?;
    let mut refreshed: Vec<Bead> = beads
        .into_iter()
        .filter(|b| b.id == root.id || b.parent_id.as_deref() == Some(root.id.as_str()))
        .collect();
    refreshed.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
    Ok(json!({
        "ok": true,
        "molecule_id": root.id,
        "template": template.name,
        "steps_created": steps_created,
        "beads": refreshed,
    }))
}

/// Compact closed beads by truncating verbose descriptions & progress notes into 1-line summaries
/// to keep `.beads/beads.jsonl` and agent context windows crisp.
pub fn compact_closed(workspace: &Path) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let mut compacted_count = 0usize;
    let mut bytes_saved = 0usize;
    for b in &mut beads {
        if b.status == BeadStatus::Closed && !b.compacted {
            let before = b.description.len() + b.notes.iter().map(String::len).sum::<usize>();
            let summary = b.close_summary.clone().unwrap_or_else(|| {
                b.notes
                    .last()
                    .cloned()
                    .unwrap_or_else(|| b.description.chars().take(160).collect())
            });
            b.description = summary;
            b.notes.clear();
            b.compacted = true;
            let after = b.description.len();
            bytes_saved += before.saturating_sub(after);
            compacted_count += 1;
        }
    }
    if compacted_count > 0 {
        write_beads_unlocked(workspace, &mut beads)?;
    }
    Ok(json!({
        "ok": true,
        "compacted_beads": compacted_count,
        "bytes_saved": bytes_saved,
    }))
}

fn build_prime_from_loaded(
    workspace: &Path,
    agent: Option<&str>,
    beads: &[Bead],
    hooks: &BTreeMap<String, AgentHook>,
    memories: &[MemoryEntry],
    mail: &[MailMessage],
) -> Value {
    let by_id: HashMap<&str, &Bead> = beads.iter().map(|b| (b.id.as_str(), b)).collect();
    let mut open_count = 0usize;
    let mut in_progress_count = 0usize;
    let mut blocked_count = 0usize;
    let mut closed_count = 0usize;
    let mut ready_list: Vec<&Bead> = Vec::new();
    let mut convoys: Vec<Value> = Vec::new();

    for b in beads {
        match b.status {
            BeadStatus::Open => {
                open_count += 1;
                if active_blockers(b, &by_id).is_empty() {
                    if !is_container_kind(&b.kind) {
                        ready_list.push(b);
                    }
                } else {
                    blocked_count += 1;
                }
            }
            BeadStatus::InProgress => in_progress_count += 1,
            BeadStatus::Closed => closed_count += 1,
            BeadStatus::Blocked => blocked_count += 1,
        }
        if is_container_kind(&b.kind) && b.status != BeadStatus::Closed {
            let kids: Vec<&Bead> = beads
                .iter()
                .filter(|c| c.parent_id.as_deref() == Some(b.id.as_str()))
                .collect();
            let done_kids = kids
                .iter()
                .filter(|c| c.status == BeadStatus::Closed)
                .count();
            convoys.push(json!({
                "id": b.id,
                "kind": b.kind,
                "title": b.title,
                "done": done_kids,
                "total": kids.len(),
            }));
        }
    }

    ready_list.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
    let ready_total = ready_list.len();
    let top_ready: Vec<Value> = ready_list
        .into_iter()
        .take(8)
        .map(|b| {
            json!({
                "id": b.id,
                "p": b.priority,
                "kind": b.kind,
                "title": b.title,
                "parent_id": b.parent_id,
            })
        })
        .collect();

    let is_live_hook = |h: &AgentHook| {
        by_id
            .get(h.bead_id.as_str())
            .is_some_and(|b| b.status != BeadStatus::Closed)
    };

    let active_hook = agent
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .and_then(|a| {
            hooks.get(a).or_else(|| {
                hooks
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(a))
                    .map(|(_, v)| v)
            })
        })
        .filter(|h| is_live_hook(h))
        .map(|h| {
            let pinned_bead = by_id.get(h.bead_id.as_str()).copied();
            json!({
                "gupp": "ACTIVE HOOK: Resume this bead immediately before claiming new work.",
                "hook": h,
                "bead": pinned_bead.map(|b| {
                    json!({
                        "id": b.id,
                        "title": b.title,
                        "status": b.status,
                        "priority": b.priority,
                    })
                }),
            })
        });

    let live_hooks: Vec<&AgentHook> = hooks.values().filter(|h| is_live_hook(h)).collect();
    let stale_hooks_count = hooks.len().saturating_sub(live_hooks.len());
    let mem_compact: Vec<Value> = memories
        .iter()
        .take(12)
        .map(|m| json!({ "key": m.key, "fact": m.fact }))
        .collect();

    let mut labels = BTreeSet::new();
    for b in beads {
        for l in &b.labels {
            labels.insert(l.clone());
        }
    }

    let agent_clean = agent.map(str::trim).filter(|a| !a.is_empty());
    let unread_for_agent: Vec<&MailMessage> = mail
        .iter()
        .filter(|m| !m.acked)
        .filter(|m| {
            agent_clean
                .is_none_or(|t| m.to.eq_ignore_ascii_case(t) || m.to.eq_ignore_ascii_case("all"))
        })
        .collect();
    let unread_mail_count = unread_for_agent.len();
    let compact_unread_mail: Vec<Value> = unread_for_agent
        .into_iter()
        .take(5)
        .map(|m| {
            json!({
                "id": m.id,
                "from": m.from,
                "subject": m.subject,
                "bead_id": m.bead_id,
            })
        })
        .collect();

    json!({
        "ok": true,
        "initialized": beads_dir(workspace).is_dir(),
        "agent": agent_clean,
        "counts": {
            "total": beads.len(),
            "open": open_count,
            "in_progress": in_progress_count,
            "blocked": blocked_count,
            "closed": closed_count,
            "ready": ready_total,
            "hooks": live_hooks.len(),
            "stale_hooks": stale_hooks_count,
            "memories": memories.len(),
            "unread_mail": unread_mail_count,
        },
        "active_hook": active_hook,
        "hooks": live_hooks,
        "unread_mail": compact_unread_mail,
        "ready": top_ready,
        "convoys": convoys,
        "memories": mem_compact,
        "labels": labels,
    })
}

/// Generate a compact (~250-400 token) session-start briefing (`bd prime`) for a waking AI agent:
/// active GUPP hook (highest priority!), top ready queue, active convoys/epics, and durable memories.
pub fn prime(workspace: &Path, agent: Option<&str>) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let beads = read_beads_unlocked(workspace)?;
    let hooks = read_hooks_unlocked(workspace)?;
    let memories = read_memories_unlocked(workspace)?;
    let mail = read_mail_unlocked(workspace)?;
    Ok(build_prime_from_loaded(
        workspace, agent, &beads, &hooks, &memories, &mail,
    ))
}

/// Single-lock snapshot returning `{ prime, beads, ready, hooks, mail, agents, memories }`
/// in ONE disk read per store file.
pub fn snapshot(workspace: &Path) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let beads = read_beads_unlocked(workspace)?;
    let hooks = read_hooks_unlocked(workspace)?;
    let mail = read_mail_unlocked(workspace)?;
    let agents = read_agents_unlocked(workspace)?;
    let memories = read_memories_unlocked(workspace)?;

    let prime_val = build_prime_from_loaded(workspace, None, &beads, &hooks, &memories, &mail);

    let mut beads_sorted = beads.clone();
    beads_sorted.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
    });

    let by_id: HashMap<&str, &Bead> = beads.iter().map(|b| (b.id.as_str(), b)).collect();
    let mut ready: Vec<Bead> = beads
        .iter()
        .filter(|b| b.status == BeadStatus::Open)
        .filter(|b| active_blockers(b, &by_id).is_empty())
        .cloned()
        .collect();
    ready.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
    if ready.len() > 50 {
        ready.truncate(50);
    }

    let hooks_vec: Vec<AgentHook> = hooks.into_values().collect();
    let agents_vec: Vec<AgentIdentity> = agents.into_values().collect();

    Ok(json!({
        "prime": prime_val,
        "beads": beads_sorted,
        "ready": ready,
        "hooks": hooks_vec,
        "mail": mail,
        "agents": agents_vec,
        "memories": memories,
    }))
}

/// Atomically add a single normalized label to a bead if not already present.
pub(crate) fn add_label(workspace: &Path, bead_id: &str, label: &str) -> Result<Bead, String> {
    let norm = label.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return Err("Label cannot be empty.".into());
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let now = now_iso();
    let updated = {
        let bead = beads
            .iter_mut()
            .find(|b| b.id == bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        if !bead.labels.contains(&norm) {
            bead.labels.push(norm);
            bead.labels.sort();
            bead.labels.dedup();
            bead.updated_at = now;
        }
        bead.clone()
    };
    write_beads_unlocked(workspace, &mut beads)?;
    Ok(updated)
}

/// Update editable fields on an existing bead.
pub fn update_bead(
    workspace: &Path,
    bead_id: &str,
    input: UpdateBeadInput,
) -> Result<Bead, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    if let Some(ref pid) = input.parent_id {
        if !pid.is_empty() && !beads.iter().any(|b| b.id == *pid) {
            return Err(format!("Parent bead `{pid}` not found."));
        }
        if !pid.is_empty() && creates_cycle(&beads, bead_id, pid) {
            return Err(format!(
                "Parent link `{bead_id}` -> `{pid}` creates a cycle."
            ));
        }
    }
    let now = now_iso();
    let (updated, prev_assignee, transitioned_to_closed) = {
        let bead = beads
            .iter_mut()
            .find(|b| b.id == bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        let was_closed = bead.status == BeadStatus::Closed;
        let prev_assignee = bead.assignee.clone();
        let mut transitioned_to_closed = false;
        if let Some(title) = input.title {
            let trimmed = title.trim().to_string();
            if trimmed.is_empty() || trimmed.chars().count() > 200 {
                return Err("Bead title must be 1..=200 characters.".into());
            }
            bead.title = trimmed;
        }
        if let Some(desc) = input.description {
            bead.description = desc.trim().to_string();
        }
        if let Some(status) = input.status {
            if status == BeadStatus::Closed {
                if !was_closed {
                    transitioned_to_closed = true;
                }
                if bead.closed_at.is_none() {
                    bead.closed_at = Some(now.clone());
                }
            } else if was_closed {
                bead.closed_at = None;
            }
            bead.status = status;
        }
        if let Some(prio) = input.priority {
            bead.priority = prio.min(4);
        }
        if let Some(labels) = input.labels {
            let mut norm: Vec<String> = labels
                .into_iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            norm.sort();
            norm.dedup();
            bead.labels = norm;
        }
        if let Some(pid) = input.parent_id {
            if pid.trim().is_empty() {
                bead.parent_id = None;
            } else {
                bead.parent_id = Some(pid.trim().to_string());
            }
        }
        bead.updated_at = now;
        (bead.clone(), prev_assignee, transitioned_to_closed)
    };
    write_beads_unlocked(workspace, &mut beads)?;

    if transitioned_to_closed {
        let mut hooks = read_hooks_unlocked(workspace)?;
        let removed_hook_agents: Vec<String> = hooks
            .iter()
            .filter(|(_, h)| h.bead_id == bead_id)
            .map(|(k, _)| k.clone())
            .collect();
        if !removed_hook_agents.is_empty() {
            hooks.retain(|_, h| h.bead_id != bead_id);
            let _ = write_hooks_unlocked(workspace, &hooks);
        }
        clear_agents_for_bead_unlocked(
            workspace,
            bead_id,
            prev_assignee.as_deref(),
            &removed_hook_agents,
        );
    }

    Ok(updated)
}

/// Set or clear a bead's target `assignee` without changing its `status`
/// (e.g. Muse pre-assigning an open bead to `antigravity` or `codex`).
/// Clears stale old-owner GUPP hooks if reassigning an `InProgress` bead.
pub fn assign_bead(
    workspace: &Path,
    bead_id: &str,
    assignee: Option<&str>,
) -> Result<Bead, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let now = now_iso();
    let next_assignee = assignee
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let (updated, clear_old_hook_owner) = {
        let bead = beads
            .iter_mut()
            .find(|b| b.id == bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        let was_in_progress = bead.status == BeadStatus::InProgress;
        let prev_assignee = bead.assignee.clone();
        let owner_changed = prev_assignee.as_deref().map(str::to_ascii_lowercase) != next_assignee;
        bead.assignee = next_assignee.clone();
        bead.updated_at = now;
        (
            bead.clone(),
            if was_in_progress && owner_changed {
                prev_assignee
            } else {
                None
            },
        )
    };
    write_beads_unlocked(workspace, &mut beads)?;

    if clear_old_hook_owner.is_some()
        || (updated.status == BeadStatus::InProgress && next_assignee.is_none())
    {
        let mut hooks = read_hooks_unlocked(workspace)?;
        let mut removed_hook_agents: Vec<String> = hooks
            .iter()
            .filter(|(k, h)| {
                h.bead_id == bead_id
                    && next_assignee
                        .as_deref()
                        .is_none_or(|next| !k.eq_ignore_ascii_case(next))
            })
            .map(|(k, _)| k.clone())
            .collect();
        if !removed_hook_agents.is_empty() {
            hooks.retain(|k, h| {
                !(h.bead_id == bead_id
                    && next_assignee
                        .as_deref()
                        .is_none_or(|next| !k.eq_ignore_ascii_case(next)))
            });
            let _ = write_hooks_unlocked(workspace, &hooks);
        }
        if let Some(old_owner) = clear_old_hook_owner {
            if !removed_hook_agents
                .iter()
                .any(|a| a.eq_ignore_ascii_case(&old_owner))
            {
                removed_hook_agents.push(old_owner);
            }
        }
        if !removed_hook_agents.is_empty() {
            clear_agents_for_bead_unlocked(workspace, bead_id, None, &removed_hook_agents);
        }
    }

    Ok(updated)
}

/// Reopen a closed bead back into `open`.
pub fn reopen_bead(workspace: &Path, bead_id: &str) -> Result<Bead, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let now = now_iso();
    let updated = {
        let bead = beads
            .iter_mut()
            .find(|b| b.id == bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        bead.status = BeadStatus::Open;
        bead.closed_at = None;
        bead.assignee = None;
        bead.updated_at = now;
        bead.clone()
    };
    write_beads_unlocked(workspace, &mut beads)?;
    Ok(updated)
}

/// Remove a typed dependency edge `bead_id -> target_id`.
pub fn remove_dependency(
    workspace: &Path,
    bead_id: &str,
    target_id: &str,
    kind: Option<DepKind>,
) -> Result<Bead, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut beads = read_beads_unlocked(workspace)?;
    let now = now_iso();
    let updated = {
        let bead = beads
            .iter_mut()
            .find(|b| b.id == bead_id)
            .ok_or_else(|| format!("Bead `{bead_id}` not found."))?;
        bead.deps
            .retain(|d| !(d.target_id == target_id && kind.as_ref().is_none_or(|k| &d.kind == k)));
        bead.updated_at = now;
        bead.clone()
    };
    write_beads_unlocked(workspace, &mut beads)?;
    Ok(updated)
}

/// Full-text SQLite FTS5 BM25 search across bead titles, descriptions, and labels.
pub fn search_fts(workspace: &Path, query: &str, limit: usize) -> Result<Vec<Bead>, String> {
    let clean = query.trim();
    if clean.is_empty() {
        return list_beads(workspace, None, None, None);
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let beads = read_beads_unlocked(workspace)?;
    ensure_cache_hydrated(workspace, &beads);

    let fts_terms: Vec<String> = clean
        .split_whitespace()
        .map(|w| {
            let safe: String = w
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            safe
        })
        .filter(|s| !s.is_empty())
        .map(|s| format!("\"{s}\"*"))
        .collect();
    if fts_terms.is_empty() {
        return Ok(Vec::new());
    }
    let match_expr = fts_terms.join(" AND ");
    let cap = if limit == 0 { 25 } else { limit.min(100) } as i64;

    let conn = open_cache_db(workspace)?;
    let mut stmt = conn
        .prepare(
            "SELECT id FROM beads_fts WHERE beads_fts MATCH ?1 ORDER BY bm25(beads_fts) LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let ids: Vec<String> = stmt
        .query_map(params![match_expr, cap], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();

    let by_id: HashMap<&str, &Bead> = beads.iter().map(|b| (b.id.as_str(), b)).collect();
    let mut out = Vec::new();
    for id in ids {
        if let Some(b) = by_id.get(id.as_str()) {
            out.push((*b).clone());
        }
    }
    Ok(out)
}

/// Create a Gas Town Convoy batching existing bead IDs under one macro tracking bead.
pub fn create_convoy(
    workspace: &Path,
    title: &str,
    description: &str,
    priority: u8,
    bead_ids: &[String],
) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cfg = ensure_initialized_unlocked(workspace, None)?;
    let mut beads = read_beads_unlocked(workspace)?;

    let mut unique_targets: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for bid in bead_ids {
        let trimmed = bid.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !beads.iter().any(|b| b.id == trimmed) {
            return Err(format!("Bead `{trimmed}` not found."));
        }
        if seen.insert(trimmed.to_string()) {
            unique_targets.push(trimmed.to_string());
        }
    }

    let convoy = append_bead(
        &mut beads,
        &cfg,
        CreateBeadInput {
            title: title.to_string(),
            description: description.to_string(),
            kind: BeadKind::Convoy,
            priority: priority.min(4),
            parent_id: None,
            labels: vec!["convoy".into()],
            blocked_by: vec![],
        },
    )?;

    let mut attached = Vec::new();
    for target_id in &unique_targets {
        if target_id == &convoy.id {
            continue;
        }
        add_dependency_in_memory(&mut beads, target_id, &convoy.id, DepKind::ParentChild)?;
        attached.push(target_id.clone());
    }

    write_beads_unlocked(workspace, &mut beads)?;
    Ok(json!({
        "ok": true,
        "convoy": convoy,
        "attached_beads": attached,
    }))
}

/// Send a persistent Gas Town agent-to-agent mail message (`.beads/mail.jsonl`).
pub fn send_mail(
    workspace: &Path,
    from: &str,
    to: &str,
    subject: &str,
    body: &str,
    bead_id: Option<&str>,
) -> Result<MailMessage, String> {
    let from = from.trim();
    let to = to.trim();
    let subject = subject.trim();
    if from.is_empty() || to.is_empty() || subject.is_empty() {
        return Err("Mail requires `from`, `to`, and `subject`.".into());
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ensure_initialized_unlocked(workspace, None)?;
    let mut msgs = read_mail_unlocked(workspace)?;
    let id_hex = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let msg = MailMessage {
        id: format!("mail-{id_hex}"),
        from: from.to_string(),
        to: to.to_string(),
        subject: subject.to_string(),
        body: body.trim().to_string(),
        bead_id: bead_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        acked: false,
        created_at: now_iso(),
    };
    msgs.push(msg.clone());
    write_mail_unlocked(workspace, &mut msgs)?;
    Ok(msg)
}

/// Read Gas Town mail inbox (optionally filtered by recipient agent and unread status).
pub fn read_mail(
    workspace: &Path,
    agent: Option<&str>,
    unread_only: bool,
) -> Result<Vec<MailMessage>, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let msgs = read_mail_unlocked(workspace)?;
    let target = agent.map(str::trim).filter(|s| !s.is_empty());
    Ok(msgs
        .into_iter()
        .filter(|m| !unread_only || !m.acked)
        .filter(|m| {
            target.is_none_or(|t| m.to.eq_ignore_ascii_case(t) || m.to.eq_ignore_ascii_case("all"))
        })
        .collect())
}

/// Acknowledge (mark read) a Gas Town mail message by ID.
pub fn ack_mail(workspace: &Path, mail_id: &str) -> Result<bool, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut msgs = read_mail_unlocked(workspace)?;
    let mut found = false;
    for m in &mut msgs {
        if m.id == mail_id.trim() {
            m.acked = true;
            found = true;
        }
    }
    if found {
        write_mail_unlocked(workspace, &mut msgs)?;
    }
    Ok(found)
}

/// Register or update a persistent Gas Town agent identity (mayor, polecat, refinery, witness).
pub fn register_agent(workspace: &Path, name: &str, role: &str) -> Result<AgentIdentity, String> {
    let clean = name.trim();
    if clean.is_empty() {
        return Err("Agent name is required.".into());
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ensure_initialized_unlocked(workspace, None)?;
    touch_agent_unlocked(workspace, clean, Some(role), "idle", None, false);
    let agents = read_agents_unlocked(workspace)?;
    agents
        .get(clean)
        .cloned()
        .ok_or_else(|| format!("Failed to register agent `{clean}`."))
}

/// List all registered Gas Town agent identities in the workspace.
pub fn list_agents(workspace: &Path) -> Result<Vec<AgentIdentity>, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let agents = read_agents_unlocked(workspace)?;
    Ok(agents.into_values().collect())
}

/// Reconcile & deduplicate `.beads/beads.jsonl` after Git branch merges (keeping newest
/// `updated_at` per bead ID while preserving union of deps/labels/notes) and rebuild SQLite FTS5.
pub fn reconcile_jsonl(workspace: &Path) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ensure_initialized_unlocked(workspace, None)?;
    let raw_beads = read_beads_unlocked(workspace)?;
    let before = raw_beads.len();
    let mut merged: BTreeMap<String, Bead> = BTreeMap::new();
    for b in raw_beads {
        match merged.get_mut(&b.id) {
            None => {
                merged.insert(b.id.clone(), b);
            }
            Some(existing) => {
                let (mut winner, loser) = if b.updated_at >= existing.updated_at {
                    (b, existing.clone())
                } else {
                    (existing.clone(), b)
                };
                for lbl in loser.labels {
                    if !winner.labels.contains(&lbl) {
                        winner.labels.push(lbl);
                    }
                }
                winner.labels.sort();
                for dep in loser.deps {
                    if !winner.deps.contains(&dep) {
                        winner.deps.push(dep);
                    }
                }
                for note in loser.notes {
                    if !winner.notes.contains(&note) {
                        winner.notes.push(note);
                    }
                }
                for handoff in loser.handoffs {
                    if !winner.handoffs.contains(&handoff) {
                        winner.handoffs.push(handoff);
                    }
                }
                *existing = winner;
            }
        }
    }
    let mut final_list: Vec<Bead> = merged.into_values().collect();
    let deduped = before.saturating_sub(final_list.len());
    write_beads_unlocked(workspace, &mut final_list)?;
    Ok(json!({
        "ok": true,
        "total_beads": final_list.len(),
        "duplicates_merged": deduped,
        "cache_rebuilt": true,
    }))
}

/// Install a lightweight Git `post-merge` hook to auto-reconcile `.beads/` and optionally
/// append the Velum Beads protocol to `AGENTS.md`.
pub fn install_git_hooks(workspace: &Path, update_agents_md: bool) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ensure_initialized_unlocked(workspace, None)?;

    let mut installed_hook = false;
    let git_hooks_dir = workspace.join(".git").join("hooks");
    if git_hooks_dir.is_dir() {
        let hook_path = git_hooks_dir.join("post-merge");
        let snippet = "\n# Velum Beads auto-reconcile\nif command -v vbd >/dev/null 2>&1; then vbd sync --json >/dev/null 2>&1 || true; fi\n";
        let existing = fs::read_to_string(&hook_path).unwrap_or_else(|_| "#!/bin/sh\n".into());
        if !existing.contains("Velum Beads auto-reconcile") {
            let next = format!("{existing}{snippet}");
            fs::write(&hook_path, next).map_err(|e| e.to_string())?;
        }
        installed_hook = true;
    }

    let mut updated_agents_md = false;
    if update_agents_md {
        let agents_md = workspace.join("AGENTS.md");
        let existing = fs::read_to_string(&agents_md).unwrap_or_default();
        if !existing.contains("## Velum Beads") {
            let block = "\n## Velum Beads (Git-Backed Work Graph & Memory)\n\
- Run `beads_prime` (or `vbd prime --json`) at session start; follow any pinned GUPP hook first.\n\
- Claim tasks atomically via `beads_manage(action=\"claim\")` before editing; close with a summary when done.\n\
- Record durable architecture constraints via `beads_memory(action=\"remember\")`.\n";
            let next = if existing.is_empty() {
                block.trim_start().to_string()
            } else {
                format!("{existing}\n{block}")
            };
            fs::write(&agents_md, next).map_err(|e| e.to_string())?;
            updated_agents_md = true;
        }
    }

    Ok(json!({
        "ok": true,
        "git_post_merge_installed": installed_hook,
        "agents_md_updated": updated_agents_md,
    }))
}

/// Render a compact `<velum-beads>` auto-injection prompt block for Velum Code 2 agent turns.
/// Returns an empty string when `<workspace>/.beads/` has not been initialized.
pub fn prompt_block(workspace: &Path, agent: Option<&str>) -> String {
    let cfg = crate::beads_policy::BeadsTriadConfig {
        enforcement: crate::beads_policy::BeadsEnforcementMode::Off,
        auto_init: false,
        ..Default::default()
    };
    prompt_block_with_policy(workspace, agent, &cfg)
}

/// Render a policy- and Triad-role-aware `<velum-beads>` + `<velum-beads-loop>` prompt block.
/// When mandatory enforcement is active (`Required` or `Strict`), auto-initializes `.beads/`
/// if configured and emits explicit Orchestrator / Workhorse / Specialist contracts.
pub fn prompt_block_with_policy(
    workspace: &Path,
    agent: Option<&str>,
    cfg: &crate::beads_policy::BeadsTriadConfig,
) -> String {
    let mandatory = cfg.enforcement.is_mandatory();
    if !beads_dir(workspace).is_dir() {
        if mandatory && cfg.auto_init && workspace.is_dir() {
            let _ = init(workspace, None);
        }
        if !beads_dir(workspace).is_dir() {
            return String::new();
        }
    }
    let Ok(mut summary) = prime(workspace, agent) else {
        return String::new();
    };
    let total = summary["counts"]["total"].as_u64().unwrap_or(0);
    let memories = summary["counts"]["memories"].as_u64().unwrap_or(0);
    let hooks = summary["counts"]["hooks"].as_u64().unwrap_or(0);
    let unread_mail = summary["counts"]["unread_mail"].as_u64().unwrap_or(0);
    if !mandatory && total == 0 && memories == 0 && hooks == 0 && unread_mail == 0 {
        return String::new();
    }
    // Historical facts are retrieved deliberately, never presented as live state.
    let Ok(mut entries) = recall_filtered(workspace, None, None) else {
        return String::new();
    };
    entries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.key.cmp(&b.key)));
    let index: Vec<Value> = entries.iter().take(24).map(|m| json!({
        "key": m.key,
        "updated_at": m.updated_at,
        "status": if m.tags.iter().any(|t| t == "superseded") { "superseded" } else { "historical; verify before use" },
    })).collect();
    summary.as_object_mut().unwrap().remove("memories");
    summary["memory_index"] = json!(index);
    summary["memory_index_omitted"] = json!(entries.len().saturating_sub(24));
    summary["memory_guidance"] = json!("Recall relevant facts with beads_memory(action=recall, key=...) or query. An empty query lists all memories. Updated timestamps record storage, not verification. Current tool results and repository state take precedence over historical facts. Tag replaced memories superseded; do not infer supersession from age alone.");
    let agent_clean = agent.map(str::trim).filter(|s| !s.is_empty());
    let role = agent_clean
        .map(|a| crate::beads_policy::role_for_agent(a, cfg))
        .unwrap_or(crate::beads_policy::TriadRole::Workhorse);
    if mandatory {
        summary["policy"] = cfg.summary_json();
        summary["your_triad_role"] = json!(role.as_str());
    }
    let raw = serde_json::to_string(&summary).unwrap_or_default();
    if raw.is_empty() {
        return String::new();
    }
    let identity_hint = agent_clean
        .map(|a| format!(" (your stable agent identity is `{a}`)"))
        .unwrap_or_default();
    if !mandatory {
        return format!(
            "Velum Beads workspace graph & Gas Town hooks{identity_hint}:\n\
             <velum-beads>\n{raw}\n</velum-beads>\n\
             <velum-beads-loop>\n\
             Active Beads workflow (this workspace has `.beads/` initialized):\n\
             1. GUPP first: if `active_hook` or `unread_mail` is present above, resume that hooked bead or acknowledge mail before starting unrelated work.\n\
             2. Track multi-step work: before editing code for a non-trivial task, claim a matching ready bead (or create + claim one) via `beads_manage` and pin it via `beads_hook(action=\"pin\")`. Skip creating beads for trivial 1-turn Q&A.\n\
             3. Close & remember: close completed beads with a concrete `summary` via `beads_manage(action=\"close\")` (auto-clears the hook), and save durable architecture facts or pitfalls via `beads_memory(action=\"remember\")`.\n\
             </velum-beads-loop>\n\n"
        );
    }

    let strict_clause = if cfg.enforcement == crate::beads_policy::BeadsEnforcementMode::Strict {
        "\n4. STRICT ENFORCEMENT ACTIVE: mutating host tools are blocked unless you have a claimed + pinned bead, and post-turn file diffs are audited automatically."
    } else {
        "\n4. MANDATORY AUDIT ACTIVE: workspace file mutations without a claimed/pinned bead are flagged at turn end as off-bead violations."
    };

    let role_rules = match role {
        crate::beads_policy::TriadRole::Orchestrator => format!(
            "MANDATORY BEADS PROCESS ({mode} · Role: ORCHESTRATOR `{orch}`):\n\
             1. Plan in Beads FIRST: decompose every non-trivial feature, refactor, or project into a Beads DAG/Convoy via `beads_manage` (`create` + `dep_add` + `convoy_create`), and pin your own active epic/convoy via `beads_hook(action=\"pin\", role=\"mayor\")`.\n\
             2. Route via the Triad: assign standard implementation/UI/test beads to workhorse `{work}` (default), and tag asset, 3D/Forge, design, architecture, security, or hard-decision beads with labels (`asset`, `hard`, `architecture`, `decision`) or `assignee: \"{spec}\"`.\n\
             3. Orchestrate & Verify: launch parallel execution with `beads_convoy(action=\"start\", triad_routing=true)` (or `delegate_task`), review `beads_mail` escalations, close completed epics with concrete summaries, and persist durable facts via `beads_memory(action=\"remember\")`.{strict_clause}",
            mode = cfg.enforcement.label().to_uppercase(),
            orch = cfg.orchestrator_provider,
            work = cfg.workhorse_provider,
            spec = cfg.specialist_provider,
        ),
        crate::beads_policy::TriadRole::Specialist => format!(
            "MANDATORY BEADS PROCESS ({mode} · Role: SPECIALIST `{spec}` — Assets & Hard Choices):\n\
             1. GUPP first: resume `active_hook` or acknowledge `unread_mail` before starting unrelated work.\n\
             2. Mandatory bead lock: before creating assets or modifying code, claim a matching bead (or create + claim one) via `beads_manage` and pin it via `beads_hook(action=\"pin\", role=\"architect\")`. Only pure 1-turn read-only Q&A is exempt.\n\
             3. Close & report: close completed beads with a concrete summary via `beads_manage(action=\"close\")`, save architectural decisions via `beads_memory(action=\"remember\")`, and report outcomes to orchestrator `{orch}` via `beads_mail` when coordinating.{strict_clause}",
            mode = cfg.enforcement.label().to_uppercase(),
            spec = cfg.specialist_provider,
            orch = cfg.orchestrator_provider,
        ),
        crate::beads_policy::TriadRole::Workhorse => format!(
            "MANDATORY BEADS PROCESS ({mode} · Role: WORKHORSE `{work}`):\n\
             1. GUPP first: resume `active_hook` or acknowledge `unread_mail` before starting unrelated work.\n\
             2. Mandatory bead lock: BEFORE editing any code or files, claim a matching ready bead (or create + claim one) via `beads_manage` and pin it via `beads_hook(action=\"pin\", role=\"polecat\")`. Only pure 1-turn read-only Q&A is exempt.\n\
             3. Close & escalate: close completed beads with a concrete `summary` via `beads_manage(action=\"close\")` (auto-clears hook) and save pitfalls via `beads_memory(action=\"remember\")`. Escalate complex asset creation or hard architectural choices to `{spec}` / notify `{orch}` via `beads_mail`.{strict_clause}",
            mode = cfg.enforcement.label().to_uppercase(),
            work = cfg.workhorse_provider,
            spec = cfg.specialist_provider,
            orch = cfg.orchestrator_provider,
        ),
    };

    format!(
        "Velum Beads workspace graph & Gas Town hooks{identity_hint}:\n\
         <velum-beads>\n{raw}\n</velum-beads>\n\
         <velum-beads-loop>\n{role_rules}\n</velum-beads-loop>\n\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_indexes_history_without_injecting_facts() {
        let ws = temp_workspace("memory_index");
        init(&ws, Some("vb")).unwrap();
        for i in 0..26 {
            remember(
                &ws,
                &format!("fact-{i:02}"),
                "Historical body should only appear on recall",
                vec![],
            )
            .unwrap();
        }
        remember(
            &ws,
            "old-architecture",
            "Superseded implementation details",
            vec!["superseded".into()],
        )
        .unwrap();
        let block = prompt_block(&ws, Some("codex"));
        assert!(!block.contains("Historical body should only appear on recall"));
        assert!(!block.contains("Superseded implementation details"));
        let raw = block
            .split_once("<velum-beads>\n")
            .unwrap()
            .1
            .split_once("\n</velum-beads>")
            .unwrap()
            .0;
        let value: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(value["memory_index"].as_array().unwrap().len(), 24);
        assert_eq!(value["memory_index_omitted"], 3);
        assert_eq!(value["memory_index"][0]["key"], "old-architecture");
        assert_eq!(value["memory_index"][0]["status"], "superseded");
        assert_eq!(
            recall_filtered(&ws, Some("fact-00"), None).unwrap()[0].fact,
            "Historical body should only appear on recall"
        );
        let _ = fs::remove_dir_all(ws);
    }

    fn temp_workspace(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "velum_beads_test_{tag}_{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn init_create_hash_ids_children_and_ready_dag() {
        let ws = temp_workspace("dag");
        let init_res = init(&ws, Some("gt")).expect("init");
        assert_eq!(init_res["prefix"], "gt");
        assert!(ws.join(".beads/beads.jsonl").is_file());
        assert!(ws.join(".beads/.gitignore").is_file());

        let epic = create_bead(
            &ws,
            CreateBeadInput {
                title: "Ship Rust Beads".into(),
                description: "Build git-backed work graph".into(),
                kind: BeadKind::Epic,
                priority: 1,
                parent_id: None,
                labels: vec!["rust".into(), "core".into()],
                blocked_by: vec![],
            },
        )
        .expect("create epic");
        assert!(epic.id.starts_with("gt-"));

        let c1 = create_bead(
            &ws,
            CreateBeadInput {
                title: "Write storage layer".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 0,
                parent_id: Some(epic.id.clone()),
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .expect("c1");
        assert_eq!(c1.id, format!("{}.1", epic.id));

        let c2 = create_bead(
            &ws,
            CreateBeadInput {
                title: "Wire MCP tools".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: Some(epic.id.clone()),
                labels: vec![],
                blocked_by: vec![c1.id.clone()],
            },
        )
        .expect("c2");
        assert_eq!(c2.id, format!("{}.2", epic.id));

        // Cycle must be rejected (c1 -> c2 while c2 already blocks on c1)
        let cyc = add_dependency(&ws, &c1.id, &c2.id, DepKind::Blocks);
        assert!(cyc.is_err());

        // Only epic and c1 are ready; c2 is blocked by c1
        let ready = ready_beads(&ws, 10).expect("ready");
        let ready_ids: Vec<&str> = ready.iter().map(|b| b.id.as_str()).collect();
        assert!(ready_ids.contains(&c1.id.as_str()));
        assert!(!ready_ids.contains(&c2.id.as_str()));
        assert_eq!(ready[0].id, c1.id); // P0 sorts first

        // Atomic claim prevents double-claiming by a second polecat
        claim_bead(&ws, &c1.id, "polecat-1").expect("claim 1");
        assert!(claim_bead(&ws, &c1.id, "polecat-2").is_err());

        // Closing c1 automatically unblocks c2 into ready queue
        close_bead(&ws, &c1.id, Some("Storage + SQLite cache complete"), false).expect("close c1");
        let ready2 = ready_beads(&ws, 10).expect("ready2");
        assert!(ready2.iter().any(|b| b.id == c2.id));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn gastown_hooks_molecules_wisps_memory_and_prime() {
        let ws = temp_workspace("gastown");
        init(&ws, Some("vb")).expect("init");

        // Pour a reusable molecule template into a connected 4-step graph
        let tpl = builtin_molecule("feature-delivery").expect("builtin template");
        let poured = pour_molecule(&ws, &tpl, "Native Beads Engine", 1).expect("pour");
        let mol_id = poured["molecule_id"].as_str().expect("mol id").to_string();
        assert_eq!(poured["steps_created"], 4);

        let step1 = format!("{mol_id}.1");
        let step4 = format!("{mol_id}.4");

        // Pin GUPP hook to polecat-alpha
        pin_hook(
            &ws,
            "polecat-alpha",
            &step1,
            Some("polecat"),
            Some("feat/beads"),
            None,
            Some("Finish interface contract before coding"),
        )
        .expect("pin hook");

        remember(
            &ws,
            "storage-format",
            "Canonical source of truth is .beads/beads.jsonl; cache.db is gitignored.",
            vec!["architecture".into()],
        )
        .expect("remember");

        let briefing = prime(&ws, Some("polecat-alpha")).expect("prime");
        assert_eq!(briefing["active_hook"]["hook"]["bead_id"], step1);
        assert_eq!(briefing["counts"]["memories"], 1);
        assert_eq!(recall(&ws, Some("jsonl")).expect("recall").len(), 1);

        // Close step1 -> automatically clears polecat-alpha's hook
        close_bead(&ws, &step1, Some("Spec locked"), false).expect("close step1");
        let hook_after = check_hook(&ws, "polecat-alpha").expect("check hook");
        assert_eq!(hook_after["has_work"], false);

        // Step4 is a Wisp -> closing with burn=true removes it cleanly
        let burned = close_bead(&ws, &step4, Some("CI green"), true).expect("burn wisp");
        assert_eq!(burned["burned"], true);
        assert!(show_bead(&ws, &step4).is_err());

        // Compaction shrinks closed beads
        let cmp = compact_closed(&ws).expect("compact");
        assert_eq!(cmp["compacted_beads"], 1);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn v2_fts_mail_roster_convoy_reconcile_and_prompt_block() {
        let ws = temp_workspace("v2_full");
        init(&ws, Some("vb")).expect("init");

        let a = create_bead(
            &ws,
            CreateBeadInput {
                title: "Implement SQLite FTS5 indexing".into(),
                description: "Add BM25 ranking over beads titles and descriptions".into(),
                kind: BeadKind::Feature,
                priority: 1,
                parent_id: None,
                labels: vec!["sqlite".into(), "search".into()],
                blocked_by: vec![],
            },
        )
        .expect("create a");
        let b = create_bead(
            &ws,
            CreateBeadInput {
                title: "Wire Gas Town agent mail".into(),
                description: "Persist asynchronous mayor to polecat messages".into(),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: None,
                labels: vec!["gastown".into()],
                blocked_by: vec![a.id.clone()],
            },
        )
        .expect("create b");

        // FTS5 search matches title/description terms cleanly
        let hits = search_fts(&ws, "SQLite BM25", 5).expect("fts search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, a.id);

        // Update + remove dependency + reopen lifecycle
        let upd = update_bead(
            &ws,
            &b.id,
            UpdateBeadInput {
                priority: Some(0),
                ..Default::default()
            },
        )
        .expect("update b");
        assert_eq!(upd.priority, 0);
        remove_dependency(&ws, &b.id, &a.id, Some(DepKind::Blocks)).expect("rm dep");
        assert!(ready_beads(&ws, 10)
            .expect("ready")
            .iter()
            .any(|x| x.id == b.id));

        // Convoy batching
        let cv = create_convoy(
            &ws,
            "Wave 1 Ship",
            "Batch core tasks",
            1,
            std::slice::from_ref(&a.id),
        )
        .expect("convoy");
        assert_eq!(cv["attached_beads"].as_array().map(Vec::len), Some(1));

        // Persistent Agent Roster + Claim/Close tracking + Gas Town Mail
        register_agent(&ws, "mayor", "mayor").expect("reg mayor");
        claim_bead(&ws, &a.id, "polecat-1").expect("claim a");
        close_bead(&ws, &a.id, Some("FTS5 live"), false).expect("close a");
        reopen_bead(&ws, &a.id).expect("reopen a");
        let roster = list_agents(&ws).expect("roster");
        let p1 = roster
            .iter()
            .find(|ag| ag.name == "polecat-1")
            .expect("polecat-1 tracked");
        assert_eq!(p1.completed_count, 1);

        let mail = send_mail(
            &ws,
            "mayor",
            "polecat-1",
            "Verify FTS5 ranking",
            "Check BM25 edge cases",
            Some(&a.id),
        )
        .expect("send mail");
        assert_eq!(
            read_mail(&ws, Some("polecat-1"), true)
                .expect("unread")
                .len(),
            1
        );

        // Auto-injected prompt_block surfaces unread mail and ready queue
        let block = prompt_block(&ws, Some("polecat-1"));
        assert!(block.contains("<velum-beads>"));
        assert!(block.contains("Verify FTS5 ranking"));

        assert!(ack_mail(&ws, &mail.id).expect("ack"));
        assert!(read_mail(&ws, Some("polecat-1"), true)
            .expect("after ack")
            .is_empty());

        // Git merge JSONL deduplication reconciler
        let raw = fs::read_to_string(ws.join(".beads/beads.jsonl")).expect("read jsonl");
        let first_line = raw.lines().next().expect("line").to_string();
        fs::write(
            ws.join(".beads/beads.jsonl"),
            format!("{raw}{first_line}\n"),
        )
        .expect("append dup");
        let rec = reconcile_jsonl(&ws).expect("reconcile");
        assert_eq!(rec["duplicates_merged"], 1);

        // AGENTS.md hook installer
        let hk = install_git_hooks(&ws, true).expect("install hooks");
        assert_eq!(hk["agents_md_updated"], true);
        assert!(fs::read_to_string(ws.join("AGENTS.md"))
            .expect("read agents")
            .contains("## Velum Beads"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn chat_handoff_preserves_hook_and_rejects_conflicts() {
        let ws = temp_workspace("handoff");
        init(&ws, Some("vb")).unwrap();
        let create = |title: &str| {
            create_bead(
                &ws,
                CreateBeadInput {
                    title: title.into(),
                    description: String::new(),
                    kind: BeadKind::Task,
                    priority: 1,
                    parent_id: None,
                    labels: vec![],
                    blocked_by: vec![],
                },
            )
            .unwrap()
            .id
        };
        let id = create("First");
        let other = create("Other");
        claim_bead(&ws, &id, "claude").unwrap();
        pin_hook(
            &ws,
            "claude",
            &id,
            None,
            Some("feat/test"),
            None,
            Some("Continue"),
        )
        .unwrap();
        pin_hook(&ws, "codex", &other, None, None, None, None).unwrap();
        assert!(handoff_chat_bead(&ws, &id, "claude", "codex").is_err());
        assert_eq!(check_hook(&ws, "codex").unwrap()["hook"]["bead_id"], other);
        clear_hook(&ws, "codex").unwrap();
        handoff_chat_bead(&ws, &id, "claude", "codex").unwrap();
        assert_eq!(check_hook(&ws, "claude").unwrap()["has_work"], false);
        let snap = check_hook(&ws, "codex").unwrap();
        assert_eq!(snap["bead"]["assignee"], "codex");
        assert_eq!(snap["hook"]["handoff_note"], "Continue");
        assert_eq!(snap["hook"]["branch"], "feat/test");
        assert!(handoff_chat_bead(&ws, &id, "claude", "muse").is_err());
        pin_hook(&ws, "claude", &other, None, None, None, None).unwrap();
        handoff_chat_bead(&ws, &other, "claude", "muse").unwrap();
        assert!(check_hook(&ws, "muse").unwrap()["bead"]["assignee"].is_null());
    }

    #[test]
    fn canonical_identity_active_loop_and_hook_lifecycle() {
        use crate::providers::Provider;

        assert_eq!(
            canonical_agent_id(Provider::Antigravity, None),
            "antigravity"
        );
        assert_eq!(canonical_agent_id(Provider::Claude, Some("   ")), "claude");
        assert_eq!(
            canonical_agent_id(Provider::Bonsai, Some("Bonsai Builder")),
            "bonsai-builder"
        );
        assert_eq!(
            canonical_agent_id(Provider::Antigravity, Some("Neon")),
            "neon"
        );

        let ws = temp_workspace("active_workflow");
        init(&ws, Some("vb")).expect("init");
        let task = create_bead(
            &ws,
            CreateBeadInput {
                title: "Wire active Beads workflow".into(),
                description: "Verify hook + roster + prompt_block alignment".into(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec!["beads".into()],
                blocked_by: vec![],
            },
        )
        .expect("create");

        let agent = canonical_agent_id(Provider::Antigravity, None);
        claim_bead(&ws, &task.id, &agent).expect("claim");
        pin_hook(
            &ws,
            &agent,
            &task.id,
            Some("polecat"),
            Some("feat/beads-active-workflow"),
            None,
            Some("Resume step 1"),
        )
        .expect("pin");

        // Roster reflects working status on pin_hook
        let roster = list_agents(&ws).expect("roster");
        let ag = roster
            .iter()
            .find(|a| a.name == agent)
            .expect("agent registered");
        assert_eq!(ag.status, "working");
        assert_eq!(ag.active_bead.as_deref(), Some(task.id.as_str()));

        // prime & prompt_block surface canonical agent identity, active_hook, and active loop
        let p = prime(&ws, Some(&agent)).expect("prime");
        assert_eq!(p["agent"].as_str(), Some(agent.as_str()));
        assert_eq!(
            p["active_hook"]["hook"]["bead_id"].as_str(),
            Some(task.id.as_str())
        );
        let block = prompt_block(&ws, Some(&agent));
        assert!(block.contains("your stable agent identity is `antigravity`"));
        assert!(block.contains("<velum-beads-loop>"));
        assert!(block.contains("ACTIVE HOOK"));

        // release_bead clears hooks pointing to the released bead and marks agent idle
        release_bead(&ws, &task.id).expect("release");
        assert!(list_hooks(&ws).expect("hooks").is_empty());
        let roster_after = list_agents(&ws).expect("roster after release");
        let ag_after = roster_after
            .iter()
            .find(|a| a.name == agent)
            .expect("agent still present");
        assert_eq!(ag_after.status, "idle");
        assert!(ag_after.active_bead.is_none());

        // clear_hook also marks agent idle
        pin_hook(&ws, &agent, &task.id, None, None, None, None).expect("re-pin");
        clear_hook(&ws, &agent).expect("clear");
        let roster_cleared = list_agents(&ws).expect("roster after clear");
        let ag_cleared = roster_cleared
            .iter()
            .find(|a| a.name == agent)
            .expect("agent after clear");
        assert_eq!(ag_cleared.status, "idle");
        assert!(ag_cleared.active_bead.is_none());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn pinned_unclaimed_close_burn_recall_key_and_prime_unread_mail() {
        let ws = temp_workspace("edge_cases");
        init(&ws, Some("vb")).expect("init");

        // 1. Pinned-without-claiming wisp: burn/close must reset roster status & active_bead
        let wisp = create_bead(
            &ws,
            CreateBeadInput {
                title: "Pinned unclaimed wisp".into(),
                description: String::new(),
                kind: BeadKind::Wisp,
                priority: 2,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .expect("create wisp");
        pin_hook(&ws, "antigravity", &wisp.id, None, None, None, None).expect("pin");
        let working = list_agents(&ws)
            .expect("roster")
            .into_iter()
            .find(|a| a.name == "antigravity")
            .expect("antigravity");
        assert_eq!(working.status, "working");
        assert_eq!(working.active_bead.as_deref(), Some(wisp.id.as_str()));

        close_bead(&ws, &wisp.id, Some("burned"), true).expect("burn");
        assert!(list_hooks(&ws).expect("hooks empty").is_empty());
        let after_burn = list_agents(&ws)
            .expect("roster after burn")
            .into_iter()
            .find(|a| a.name == "antigravity")
            .expect("antigravity");
        assert_eq!(after_burn.status, "idle");
        assert!(after_burn.active_bead.is_none());
        assert_eq!(after_burn.completed_count, 0);

        // Same for release_bead on a pinned-unclaimed task
        let task = create_bead(
            &ws,
            CreateBeadInput {
                title: "Pinned unclaimed task".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .expect("create task");
        pin_hook(&ws, "antigravity", &task.id, None, None, None, None).expect("pin task");
        release_bead(&ws, &task.id).expect("release task");
        let after_rel = list_agents(&ws)
            .expect("roster after release")
            .into_iter()
            .find(|a| a.name == "antigravity")
            .expect("antigravity");
        assert_eq!(after_rel.status, "idle");
        assert!(after_rel.active_bead.is_none());

        // 2. recall_filtered supports exact key lookup AND multi-word queries
        remember(
            &ws,
            "alpha-key",
            "DirectX 12 shader pipeline uses gaussian blur",
            vec!["dx12".into(), "shaders".into()],
        )
        .expect("remember alpha");
        remember(
            &ws,
            "beta-key",
            "SQLite FTS5 cache indexes beads titles",
            vec!["sqlite".into()],
        )
        .expect("remember beta");
        let by_key = recall_filtered(&ws, Some("ALPHA-KEY"), None).expect("by key");
        assert_eq!(by_key.len(), 1);
        assert_eq!(by_key[0].key, "alpha-key");
        let multi_word = recall_filtered(&ws, None, Some("dx12 gaussian")).expect("multi word");
        assert_eq!(multi_word.len(), 1);
        assert_eq!(multi_word[0].key, "alpha-key");

        // 3. prime surfaces unread_mail for the target agent (and broadcast "all")
        let m1 = send_mail(
            &ws,
            "mayor",
            "antigravity",
            "Check roster sync",
            "Verify unclaimed pin cleanup",
            Some(&task.id),
        )
        .expect("send m1");
        send_mail(
            &ws,
            "mayor",
            "muse",
            "Other agent mail",
            "Should not appear for antigravity",
            None,
        )
        .expect("send m2");
        let p = prime(&ws, Some("antigravity")).expect("prime");
        assert_eq!(p["counts"]["unread_mail"], 1);
        let unread = p["unread_mail"].as_array().expect("unread_mail array");
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0]["id"], m1.id);
        assert_eq!(unread[0]["subject"], "Check roster sync");

        ack_mail(&ws, &m1.id).expect("ack");
        let p_after = prime(&ws, Some("antigravity")).expect("prime after ack");
        assert_eq!(p_after["counts"]["unread_mail"], 0);
        assert!(p_after["unread_mail"]
            .as_array()
            .expect("empty array")
            .is_empty());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn handoff_bead_records_lineage_derives_role_sends_mail_and_syncs_hooks() {
        let ws = temp_workspace("handoff_full");
        init(&ws, Some("vb")).unwrap();
        let b = create_bead(
            &ws,
            CreateBeadInput {
                title: "Refactor auth pipeline".into(),
                description: "Move token validation".into(),
                kind: BeadKind::Task,
                priority: 1,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .unwrap();

        claim_bead(&ws, &b.id, "muse").unwrap();
        pin_hook(
            &ws,
            "muse",
            &b.id,
            Some("mayor"),
            Some("feat/auth"),
            Some("/tmp/wt-auth"),
            Some("Initial spec"),
        )
        .unwrap();

        // Handoff from muse (mayor) -> codex (should derive "architect", NOT copy "mayor")
        let handed = handoff_bead(
            &ws,
            &b.id,
            Some("Muse"),
            "Codex",
            None,
            "Needs security review on JWT rotation",
            "specialist_review",
            true,
            true,
        )
        .unwrap();
        assert_eq!(handed.assignee.as_deref(), Some("codex"));
        assert_eq!(handed.status, BeadStatus::InProgress);
        assert_eq!(handed.handoffs.len(), 1);
        assert_eq!(handed.handoffs[0].from, "muse");
        assert_eq!(handed.handoffs[0].to, "codex");
        assert_eq!(handed.handoffs[0].from_role, "mayor");
        assert_eq!(handed.handoffs[0].to_role, "architect");
        assert_eq!(handed.handoffs[0].reason, "specialist_review");
        assert_eq!(
            handed.handoffs[0].note,
            "Needs security review on JWT rotation"
        );
        assert!(handed
            .notes
            .iter()
            .any(|n| n.contains("Handoff muse -> codex: Needs security review on JWT rotation")));

        // Muse hook cleared, codex hook pinned with handed_off_from + preserved branch/worktree + derived role
        assert_eq!(check_hook(&ws, "muse").unwrap()["has_work"], false);
        let codex_hook = check_hook(&ws, "codex").unwrap();
        assert_eq!(codex_hook["has_work"], true);
        assert_eq!(codex_hook["hook"]["role"], "architect");
        assert_eq!(codex_hook["hook"]["handed_off_from"], "muse");
        assert_eq!(codex_hook["hook"]["branch"], "feat/auth");
        assert_eq!(codex_hook["hook"]["worktree"], "/tmp/wt-auth");

        // Mail delivered to codex
        let inbox = read_mail(&ws, Some("codex"), true).unwrap();
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].subject, format!("Handoff: {}", b.id));
        assert_eq!(inbox[0].from, "muse");

        // Handoff to queue (pin_target = false) sets status Open and clears hook
        let queued = handoff_bead(
            &ws,
            &b.id,
            Some("codex"),
            "antigravity",
            None,
            "Ready for implementation",
            "queue_handoff",
            false,
            false,
        )
        .unwrap();
        assert_eq!(queued.status, BeadStatus::Open);
        assert_eq!(queued.assignee.as_deref(), Some("antigravity"));
        assert_eq!(queued.handoffs.len(), 2);
        assert_eq!(queued.handoffs[1].to_role, "polecat");
        assert_eq!(check_hook(&ws, "codex").unwrap()["has_work"], false);
        assert_eq!(check_hook(&ws, "antigravity").unwrap()["has_work"], false);

        // Closed bead cannot be handed off
        close_bead(&ws, &b.id, Some("Done"), false).unwrap();
        assert!(handoff_bead(
            &ws,
            &b.id,
            Some("antigravity"),
            "muse",
            None,
            "nope",
            "test",
            true,
            false,
        )
        .is_err());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn hardening_pin_check_update_assign_prime_counts_and_snapshot() {
        let ws = temp_workspace("hardening");
        init(&ws, Some("vb")).unwrap();

        // Container beads should not inflate prime ready_list
        let epic = create_bead(
            &ws,
            CreateBeadInput {
                title: "Big Epic".into(),
                description: String::new(),
                kind: BeadKind::Epic,
                priority: 1,
                parent_id: None,
                labels: vec![],
                blocked_by: vec![],
            },
        )
        .unwrap();

        // Create 10 ready tasks so ready_total (10) > top_ready (8)
        let mut task_ids = Vec::new();
        for i in 0..10 {
            let t = create_bead(
                &ws,
                CreateBeadInput {
                    title: format!("Task {i}"),
                    description: String::new(),
                    kind: BeadKind::Task,
                    priority: 2,
                    parent_id: Some(epic.id.clone()),
                    labels: vec![],
                    blocked_by: vec![],
                },
            )
            .unwrap();
            task_ids.push(t.id);
        }

        // Create 1 blocked task (blocked by task_ids[0])
        let blocked = create_bead(
            &ws,
            CreateBeadInput {
                title: "Blocked downstream".into(),
                description: String::new(),
                kind: BeadKind::Task,
                priority: 2,
                parent_id: Some(epic.id.clone()),
                labels: vec![],
                blocked_by: vec![task_ids[0].clone()],
            },
        )
        .unwrap();

        let p = prime(&ws, None).unwrap();
        assert_eq!(p["counts"]["ready"], 10);
        assert_eq!(p["ready"].as_array().unwrap().len(), 8);
        assert_eq!(p["counts"]["blocked"], 1);
        assert!(p["ready"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["id"] != epic.id));

        // Claim task 0 by antigravity -> codex cannot pin_hook on it
        claim_bead(&ws, &task_ids[0], "antigravity").unwrap();
        assert!(pin_hook(&ws, "codex", &task_ids[0], None, None, None, None).is_err());
        pin_hook(&ws, "antigravity", &task_ids[0], None, None, None, None).unwrap();

        // Reassigning InProgress bead clears stale old-owner hook
        assign_bead(&ws, &task_ids[0], Some("codex")).unwrap();
        assert_eq!(check_hook(&ws, "antigravity").unwrap()["has_work"], false);

        // Pin codex and close via update_bead -> sets closed_at and clears hooks
        pin_hook(&ws, "codex", &task_ids[0], None, None, None, None).unwrap();
        let closed = update_bead(
            &ws,
            &task_ids[0],
            UpdateBeadInput {
                status: Some(BeadStatus::Closed),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(closed.closed_at.is_some());
        assert_eq!(check_hook(&ws, "codex").unwrap()["has_work"], false);

        // Cannot pin_hook on closed bead
        assert!(pin_hook(&ws, "codex", &task_ids[0], None, None, None, None).is_err());

        // Manually inject a stale hook pointing to a closed bead -> check_hook & prime ignore it
        let mut raw_hooks = BTreeMap::new();
        raw_hooks.insert(
            "ghost".to_string(),
            AgentHook {
                agent: "ghost".to_string(),
                bead_id: task_ids[0].clone(),
                role: "polecat".to_string(),
                branch: None,
                worktree: None,
                handoff_note: String::new(),
                handed_off_from: None,
                pinned_at: now_iso(),
            },
        );
        write_hooks_unlocked(&ws, &raw_hooks).unwrap();
        let chk = check_hook(&ws, "ghost").unwrap();
        assert_eq!(chk["has_work"], false);
        assert_eq!(chk["stale"], true);
        let p_ghost = prime(&ws, Some("ghost")).unwrap();
        assert!(p_ghost["active_hook"].is_null());
        assert_eq!(p_ghost["counts"]["hooks"], 0);
        assert_eq!(p_ghost["counts"]["stale_hooks"], 1);

        // Single-lock snapshot returns all expected keys
        let snap = snapshot(&ws).unwrap();
        assert!(snap["prime"].is_object());
        assert!(snap["beads"].is_array());
        assert!(snap["ready"].is_array());
        assert!(snap["hooks"].is_array());
        assert!(snap["mail"].is_array());
        assert!(snap["agents"].is_array());
        assert!(snap["memories"].is_array());
        assert!(snap["beads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == blocked.id));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn gitignore_includes_worktrees_and_atomic_pour_and_convoy_rollback() {
        let ws = temp_workspace("atomic_pour_gitignore");
        init(&ws, Some("vb")).expect("init");

        let gitignore = ws.join(BEADS_DIR).join(".gitignore");
        let content = fs::read_to_string(&gitignore).expect("gitignore");
        assert!(content.lines().any(|l| l.trim() == "worktrees/"));

        // Legacy .gitignore without worktrees/ gets updated on next init/write.
        fs::write(&gitignore, "cache.db\n*.tmp").expect("rewrite legacy gitignore");
        init(&ws, None).expect("re-init");
        let updated = fs::read_to_string(&gitignore).expect("updated gitignore");
        assert!(updated.lines().any(|l| l.trim() == "worktrees/"));

        // Invalid molecule (unknown dependency key) writes zero beads.
        let bad_tpl = MoleculeTemplate {
            name: "bad-mol".into(),
            description: "Should roll back".into(),
            steps: vec![
                MoleculeStepSpec {
                    key: "a".into(),
                    title: "Step A".into(),
                    description: String::new(),
                    kind: BeadKind::Task,
                    priority: 2,
                    after: vec![],
                },
                MoleculeStepSpec {
                    key: "b".into(),
                    title: "Step B".into(),
                    description: String::new(),
                    kind: BeadKind::Task,
                    priority: 2,
                    after: vec!["missing".into()],
                },
            ],
        };
        assert!(pour_molecule(&ws, &bad_tpl, "Should Fail", 2).is_err());
        assert!(list_beads(&ws, None, None, None).unwrap().is_empty());

        // Cyclic molecule writes zero beads.
        let cyclic_tpl = MoleculeTemplate {
            name: "cyclic-mol".into(),
            description: "Cyclic".into(),
            steps: vec![
                MoleculeStepSpec {
                    key: "a".into(),
                    title: "Step A".into(),
                    description: String::new(),
                    kind: BeadKind::Task,
                    priority: 2,
                    after: vec!["b".into()],
                },
                MoleculeStepSpec {
                    key: "b".into(),
                    title: "Step B".into(),
                    description: String::new(),
                    kind: BeadKind::Task,
                    priority: 2,
                    after: vec!["a".into()],
                },
            ],
        };
        assert!(pour_molecule(&ws, &cyclic_tpl, "Cyclic Fail", 2).is_err());
        assert!(list_beads(&ws, None, None, None).unwrap().is_empty());

        // create_convoy with unknown bead ID rolls back without creating orphan convoy.
        assert!(create_convoy(&ws, "Bad Convoy", "", 2, &["vb-missing".to_string()]).is_err());
        assert!(list_beads(&ws, None, None, None).unwrap().is_empty());

        let _ = fs::remove_dir_all(&ws);
    }
}
