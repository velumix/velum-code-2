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
const HOOKS_JSON: &str = "hooks.json";
const CONFIG_JSON: &str = "config.json";
const CACHE_DB: &str = "cache.db";

fn store_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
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
    pub pinned_at: String,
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
    crate::storage::write_bytes(&beads_jsonl_path(workspace), buf.as_bytes())?;
    let _ = rebuild_sqlite_cache(workspace, beads);
    Ok(())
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
        "PRAGMA journal_mode = WAL;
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
    for b in beads {
        let labels_json = serde_json::to_string(&b.labels).unwrap_or_else(|_| "[]".into());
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
        let content = "# Local SQLite read cache (rebuilt automatically from beads.jsonl)\ncache.db\ncache.db-shm\ncache.db-wal\n*.tmp\n";
        fs::write(&gitignore, content).map_err(|e| e.to_string())?;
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
    let title = input.title.trim().to_string();
    if title.is_empty() || title.chars().count() > 200 {
        return Err("Bead title must be 1..=200 characters.".into());
    }
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cfg = ensure_initialized_unlocked(workspace, None)?;
    let mut beads = read_beads_unlocked(workspace)?;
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
        close_summary: None,
        compacted: false,
        created_at: now.clone(),
        updated_at: now,
        closed_at: None,
    };
    beads.push(bead.clone());
    write_beads_unlocked(workspace, &mut beads)?;
    Ok(bead)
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
    let has_src = beads.iter().any(|b| b.id == bead_id);
    let has_tgt = beads.iter().any(|b| b.id == target_id);
    if !has_src {
        return Err(format!("Bead `{bead_id}` not found."));
    }
    if !has_tgt {
        return Err(format!("Target bead `{target_id}` not found."));
    }
    if matches!(kind, DepKind::Blocks | DepKind::ParentChild)
        && creates_cycle(&beads, bead_id, target_id)
    {
        return Err(format!(
            "Dependency cycle detected: `{bead_id}` -> `{target_id}` would deadlock the graph."
        ));
    }

    let now = now_iso();
    let updated = {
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
        bead.clone()
    };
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
    Ok(claimed)
}

/// Release a claimed bead back to `open`.
pub fn release_bead(workspace: &Path, bead_id: &str) -> Result<Bead, String> {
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
        if bead.status == BeadStatus::Closed {
            return Err(format!("Cannot release closed bead `{bead_id}`."));
        }
        bead.status = BeadStatus::Open;
        bead.assignee = None;
        bead.updated_at = now;
        bead.clone()
    };
    write_beads_unlocked(workspace, &mut beads)?;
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

    // Clear any hooks pinned to the closed/burned bead
    let mut hooks = read_hooks_unlocked(workspace)?;
    let before = hooks.len();
    hooks.retain(|_, h| h.bead_id != bead_id);
    if hooks.len() != before {
        let _ = write_hooks_unlocked(workspace, &hooks);
    }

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
    ensure_cache_hydrated(workspace, &beads);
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
    ensure_cache_hydrated(workspace, &beads);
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
    ensure_cache_hydrated(workspace, &beads);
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
    if !beads.iter().any(|b| b.id == bead_id) {
        return Err(format!("Cannot pin hook: bead `{bead_id}` not found."));
    }
    let mut hooks = read_hooks_unlocked(workspace)?;
    let hook = AgentHook {
        agent: agent.to_string(),
        bead_id: bead_id.to_string(),
        role: role.unwrap_or("polecat").trim().to_string(),
        branch: branch
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        worktree: worktree
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        handoff_note: handoff_note.unwrap_or("").trim().to_string(),
        pinned_at: now_iso(),
    };
    hooks.insert(agent.to_string(), hook.clone());
    write_hooks_unlocked(workspace, &hooks)?;
    Ok(hook)
}

/// Check an agent's Gas Town GUPP hook (returns the hook + pinned bead if present).
pub fn check_hook(workspace: &Path, agent: &str) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let hooks = read_hooks_unlocked(workspace)?;
    let beads = read_beads_unlocked(workspace)?;
    if let Some(hook) = hooks.get(agent.trim()) {
        let bead = beads.iter().find(|b| b.id == hook.bead_id);
        Ok(json!({
            "has_work": true,
            "gupp_directive": "GUPP: Work is pinned on your hook — resume and execute it before taking new tasks.",
            "hook": hook,
            "bead": bead,
        }))
    } else {
        Ok(json!({
            "has_work": false,
            "agent": agent.trim(),
        }))
    }
}

/// Clear an agent's GUPP hook.
pub fn clear_hook(workspace: &Path, agent: &str) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut hooks = read_hooks_unlocked(workspace)?;
    let removed = hooks.remove(agent.trim()).is_some();
    write_hooks_unlocked(workspace, &hooks)?;
    Ok(json!({ "ok": true, "agent": agent.trim(), "cleared": removed }))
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

/// Query durable memories (`bd recall`).
pub fn recall(workspace: &Path, query: Option<&str>) -> Result<Vec<MemoryEntry>, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let items = read_memories_unlocked(workspace)?;
    let q = query
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    Ok(items
        .into_iter()
        .filter(|m| {
            q.as_ref().is_none_or(|needle| {
                m.key.contains(needle)
                    || m.fact.to_ascii_lowercase().contains(needle)
                    || m.tags.iter().any(|t| t.contains(needle))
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
    let root = create_bead(
        workspace,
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
    let mut created_children = Vec::new();
    for step in &template.steps {
        let child = create_bead(
            workspace,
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
        key_to_id.insert(step.key.clone(), child.id.clone());
        created_children.push(child);
    }

    for step in &template.steps {
        let Some(child_id) = key_to_id.get(&step.key) else {
            continue;
        };
        for req_key in &step.after {
            let blocker_id = key_to_id.get(req_key).ok_or_else(|| {
                format!(
                    "Molecule step `{}` references unknown dependency key `{req_key}`.",
                    step.key
                )
            })?;
            let _ = add_dependency(workspace, child_id, blocker_id, DepKind::Blocks)?;
        }
    }

    let refreshed = list_beads(workspace, None, None, Some(&root.id))?;
    Ok(json!({
        "ok": true,
        "molecule_id": root.id,
        "template": template.name,
        "steps_created": created_children.len(),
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

/// Generate a compact (~250-400 token) session-start briefing (`bd prime`) for a waking AI agent:
/// active GUPP hook (highest priority!), top ready queue, active convoys/epics, and durable memories.
pub fn prime(workspace: &Path, agent: Option<&str>) -> Result<Value, String> {
    let _guard = store_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let beads = read_beads_unlocked(workspace)?;
    ensure_cache_hydrated(workspace, &beads);
    let hooks = read_hooks_unlocked(workspace)?;
    let memories = read_memories_unlocked(workspace)?;

    let by_id: HashMap<&str, &Bead> = beads.iter().map(|b| (b.id.as_str(), b)).collect();
    let mut open_count = 0usize;
    let mut in_progress_count = 0usize;
    let mut closed_count = 0usize;
    let mut ready_list: Vec<&Bead> = Vec::new();
    let mut convoys: Vec<Value> = Vec::new();

    for b in &beads {
        match b.status {
            BeadStatus::Open => {
                open_count += 1;
                if active_blockers(b, &by_id).is_empty() {
                    ready_list.push(b);
                }
            }
            BeadStatus::InProgress => in_progress_count += 1,
            BeadStatus::Closed => closed_count += 1,
            BeadStatus::Blocked => {}
        }
        if matches!(
            b.kind,
            BeadKind::Convoy | BeadKind::Epic | BeadKind::Molecule
        ) && b.status != BeadStatus::Closed
        {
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

    let active_hook = agent
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .and_then(|a| hooks.get(a))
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

    let all_hooks: Vec<&AgentHook> = hooks.values().collect();
    let mem_compact: Vec<Value> = memories
        .iter()
        .take(12)
        .map(|m| json!({ "key": m.key, "fact": m.fact }))
        .collect();

    let mut labels = BTreeSet::new();
    for b in &beads {
        for l in &b.labels {
            labels.insert(l.clone());
        }
    }

    Ok(json!({
        "ok": true,
        "initialized": beads_dir(workspace).is_dir(),
        "counts": {
            "total": beads.len(),
            "open": open_count,
            "in_progress": in_progress_count,
            "closed": closed_count,
            "ready": top_ready.len(),
            "hooks": all_hooks.len(),
            "memories": memories.len(),
        },
        "active_hook": active_hook,
        "hooks": all_hooks,
        "ready": top_ready,
        "convoys": convoys,
        "memories": mem_compact,
        "labels": labels,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
