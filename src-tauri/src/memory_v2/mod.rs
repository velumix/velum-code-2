//! Memory v2, slice 1: a clean-break SQLite store with FTS5 candidate
//! retrieval and BM25 chunk ranking.
//!
//! v1 stays the default. When `VELUM_MEMORY_V2=1`, the v1 [`Store`] delegates
//! reads and writes here instead of the Markdown vault. v1 notes are synced in
//! once by id (never updated afterwards, never written back); deletes leave
//! tombstones so a re-sync cannot revive them. The slice-1a JSON file is
//! imported once on first open when the database is still empty.
use crate::memory::{Capture, Meta, Note, Request, Scope, Session, Settings, Status, Usage, View};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

const STORE_VERSION: u32 = 2;
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (project_key TEXT PRIMARY KEY, enabled INTEGER NOT NULL, capture TEXT NOT NULL, budget_bytes INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS records (id TEXT PRIMARY KEY, title TEXT NOT NULL, body TEXT NOT NULL, tags TEXT NOT NULL, scope TEXT NOT NULL, project_key TEXT NOT NULL, project_path TEXT NOT NULL, bot_id TEXT, status TEXT NOT NULL, pinned INTEGER NOT NULL, kind TEXT NOT NULL, source TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, use_count INTEGER NOT NULL, last_used INTEGER NOT NULL, boost REAL NOT NULL);
CREATE TABLE IF NOT EXISTS tombstones (id TEXT PRIMARY KEY);
CREATE VIRTUAL TABLE IF NOT EXISTS records_fts USING fts5(id UNINDEXED, title, tags, body);
";
const MAX_CHUNK_BYTES: usize = 600;
const MAX_EXCERPT_BYTES: usize = 1_200;
const MAX_CHUNKS: usize = 6;
const MAX_RECORDS: usize = 2_000;
const K1: f64 = 1.2;
const B: f64 = 0.75;

pub fn enabled() -> bool {
    // v2 is the default store since the Context Pack release. Set
    // VELUM_MEMORY_V2=0 to fall back to the v1 Markdown-only path.
    !matches!(std::env::var("VELUM_MEMORY_V2").as_deref(), Ok("0"))
}

fn bonsai_rerank_enabled() -> bool {
    !matches!(std::env::var("VELUM_BONSAI_RERANK").as_deref(), Ok("0"))
}

/// Best-effort semantic rerank via the local Bonsai fast server. Returns a
/// 0-based order, or `None` when Bonsai is unreachable/slow/unparseable, in
/// which case callers keep the BM25 order. Never blocks beyond ~700 ms.
fn bonsai_order(query: &str, hits: &[Hit]) -> Option<Vec<usize>> {
    if !bonsai_rerank_enabled() || hits.len() < 2 {
        return None;
    }
    let listing: Vec<String> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            format!(
                "{}. [{}] {}",
                i + 1,
                h.record.title,
                crate::memory::cut(&h.text, 180)
            )
        })
        .collect();
    let prompt = format!(
        "Rank these memory excerpts for the request. Return ONLY comma-separated numbers, best first.\nRequest: {}\n{}",
        crate::memory::cut(query, 500),
        listing.join("\n")
    );
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_millis(700))
        .build()
        .ok()?;
    let payload = serde_json::json!({
        "model": "bonsai-fast",
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": 40, "temperature": 0.0
    });
    let resp = client
        .post("http://127.0.0.1:8090/v1/chat/completions")
        .header("Content-Type", "application/json")
        .body(payload.to_string())
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = serde_json::from_str(&resp.text().ok()?).ok()?;
    let text = body["choices"][0]["message"]["content"].as_str()?;
    let mut order: Vec<usize> = vec![];
    for part in text.split(|c: char| !c.is_ascii_digit()) {
        if part.is_empty() {
            continue;
        }
        if let Ok(n) = part.parse::<usize>() {
            if n >= 1 && n <= hits.len() && !order.contains(&(n - 1)) {
                order.push(n - 1);
            }
        }
    }
    if order.is_empty() {
        None
    } else {
        Some(order)
    }
}

fn rerank<'a>(query: &str, hits: Vec<Hit<'a>>) -> (Vec<Hit<'a>>, bool) {
    let Some(order) = bonsai_order(query, &hits) else {
        return (hits, false);
    };
    let mut taken = vec![false; hits.len()];
    let mut out: Vec<Hit> = Vec::with_capacity(hits.len());
    // Rebuild by index: hits are consumed in original order buckets.
    let mut buckets: Vec<Option<Hit>> = hits.into_iter().map(Some).collect();
    for idx in &order {
        if let Some(hit) = buckets[*idx].take() {
            taken[*idx] = true;
            out.push(hit);
        }
    }
    for hit in buckets.into_iter().flatten() {
        out.push(hit);
    }
    let _ = taken;
    (out, true)
}

fn jaccard(a: &str, b: &str) -> f64 {
    let sa: std::collections::HashSet<String> = tokens(a).into_iter().collect();
    let sb: std::collections::HashSet<String> = tokens(b).into_iter().collect();
    if sa.is_empty() || sb.is_empty() {
        return 0.0;
    }
    let inter = sa.intersection(&sb).count() as f64;
    let union = sa.union(&sb).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Tokenize like v1 `terms()`, but keep counts for BM25. Keep the stopwords in
/// sync with `memory.rs`.
fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|s| {
            s.len() > 2
                && ![
                    "the", "and", "for", "with", "that", "this", "you", "can", "are", "our",
                    "from", "have", "what", "how", "please",
                ]
                .contains(&s.as_str())
        })
        .take(500)
        .collect()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Record {
    pub id: String,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub scope: Scope,
    pub project_key: String,
    pub project_path: String,
    pub bot_id: Option<String>,
    pub status: Status,
    pub pinned: bool,
    pub kind: String,
    pub source: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub use_count: u64,
    pub last_used: u64,
    pub boost: f64,
}

fn revision(record: &Record) -> String {
    crate::memory::hash(&format!(
        "{}\n{}\n{}\n{}\n{:?}\n{:?}\n{}\n{}\n{}\n{}\n{}",
        record.id,
        record.title,
        record.body,
        record.tags.join(","),
        record.scope,
        record.status,
        record.pinned,
        record.kind,
        record.source,
        record.updated_at,
        record.boost
    ))
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct File {
    version: u32,
    settings: HashMap<String, Settings>,
    records: Vec<Record>,
    tombstones: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    title: String,
    body: String,
    #[serde(default)]
    tags: Vec<String>,
}

fn push_chunk(chunks: &mut Vec<String>, text: &str) {
    if text.len() <= MAX_CHUNK_BYTES {
        chunks.push(text.to_string());
        return;
    }
    let mut rest = text;
    while rest.len() > MAX_CHUNK_BYTES {
        let mut cut = MAX_CHUNK_BYTES.min(rest.len());
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        let (head, _) = rest.split_at(cut);
        let split = head.rfind(". ").map(|i| i + 1).unwrap_or(cut);
        let (emit, keep) = rest.split_at(split);
        chunks.push(emit.trim().to_string());
        rest = keep.trim_start();
    }
    if !rest.trim().is_empty() {
        chunks.push(rest.trim().to_string());
    }
}

fn scope_to(scope: &Scope) -> &'static str {
    match scope {
        Scope::Project => "project",
        Scope::Shared => "shared",
    }
}

fn scope_from(text: String) -> Scope {
    if text == "shared" {
        Scope::Shared
    } else {
        Scope::Project
    }
}

fn status_to(status: &Status) -> &'static str {
    match status {
        Status::Active => "active",
        Status::Pending => "pending",
        Status::Archived => "archived",
    }
}

fn status_from(text: String) -> Status {
    match text.as_str() {
        "pending" => Status::Pending,
        "archived" => Status::Archived,
        _ => Status::Active,
    }
}

fn capture_to(capture: &Capture) -> &'static str {
    match capture {
        Capture::Review => "review",
        Capture::Automatic => "automatic",
        Capture::Manual => "manual",
    }
}

fn capture_from(text: String) -> Capture {
    match text.as_str() {
        "automatic" => Capture::Automatic,
        "manual" => Capture::Manual,
        _ => Capture::Review,
    }
}

/// FTS5 candidate lookup. Returns `None` when there is nothing worth
/// filtering on (no indexable terms, no database yet, or any error), in which
/// case retrieval falls back to the full active set.
fn fts_candidates(root: &Path, prompt: &str) -> Option<HashSet<String>> {
    let terms = tokens(prompt);
    if terms.is_empty() {
        return None;
    }
    let db = root.join("store.db");
    if !db.exists() {
        return None;
    }
    let conn = Connection::open(db).ok()?;
    let query = terms
        .iter()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ");
    let mut stmt = conn
        .prepare("SELECT id FROM records_fts WHERE records_fts MATCH ? LIMIT 50")
        .ok()?;
    let rows = stmt
        .query_map([query], |row| row.get::<_, String>(0))
        .ok()?;
    let mut ids = HashSet::new();
    for id in rows.flatten() {
        ids.insert(id);
    }
    Some(ids)
}

/// Split a note body into retrieval chunks of at most [`MAX_CHUNK_BYTES`].
fn chunk_text(body: &str) -> Vec<String> {
    let mut chunks = vec![];
    let mut current = String::new();
    for paragraph in body.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
        if paragraph.len() > MAX_CHUNK_BYTES {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            push_chunk(&mut chunks, paragraph);
        } else if current.len() + paragraph.len() + 2 > MAX_CHUNK_BYTES {
            chunks.push(std::mem::take(&mut current));
            current.push_str(paragraph);
        } else {
            if !current.is_empty() {
                current.push_str("\n\n");
            }
            current.push_str(paragraph);
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks.retain(|c| !c.is_empty());
    chunks
}

struct Hit<'a> {
    record: &'a Record,
    text: String,
    score: f64,
}

/// BM25 over chunks plus v1-compatible boosts (title/tag x6 weight, pin bonus)
/// and recency/usage/learned boosts. Returns at most two chunks per record:
/// the best chunk plus its best-scoring neighbor.
fn rank<'a>(active: &[&'a Record], prompt: &str) -> Vec<Hit<'a>> {
    let query: HashSet<String> = tokens(prompt).into_iter().collect();
    if query.is_empty() {
        // v1 parity: with no indexable terms, pinned notes still match.
        let mut hits: Vec<Hit<'a>> = active
            .iter()
            .filter(|r| r.pinned)
            .filter_map(|r| {
                chunk_text(&r.body).into_iter().next().map(|text| Hit {
                    record: r,
                    text,
                    score: 12.0 + r.boost,
                })
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(MAX_CHUNKS);
        return hits;
    }
    type ChunkCounts = HashMap<String, u32>;
    let mut docs: Vec<(&'a Record, Vec<(String, ChunkCounts)>)> = vec![];
    for record in active {
        let mut chunks = vec![];
        for text in chunk_text(&record.body) {
            let mut counts = HashMap::new();
            for token in tokens(&text) {
                *counts.entry(token).or_insert(0) += 1;
            }
            chunks.push((text, counts));
        }
        if !chunks.is_empty() {
            docs.push((*record, chunks));
        }
    }
    let total: usize = docs.iter().map(|(_, c)| c.len()).sum();
    if total == 0 {
        return vec![];
    }
    let avg_len: f64 = docs
        .iter()
        .flat_map(|(_, c)| c.iter())
        .map(|(_, m)| m.values().sum::<u32>() as f64)
        .sum::<f64>()
        / total as f64;
    let mut df: HashMap<&str, usize> = HashMap::new();
    for (_, chunks) in &docs {
        let mut seen = HashSet::new();
        for (_, counts) in chunks {
            for term in counts.keys() {
                if seen.insert(term.as_str()) {
                    *df.entry(term.as_str()).or_insert(0) += 1;
                }
            }
        }
    }
    let now = crate::memory::now();
    let mut scored: Vec<(usize, usize, f64)> = vec![];
    for (doc, (record, chunks)) in docs.iter().enumerate() {
        let title_terms: HashSet<String> =
            tokens(&format!("{} {}", record.title, record.tags.join(" ")))
                .into_iter()
                .collect();
        let title_hits = query.intersection(&title_terms).count() as f64;
        let age_days = now.saturating_sub(record.updated_at) as f64 / 86_400.0;
        let recency = 2.0 * (1.0 - (age_days / 90.0).min(1.0));
        let usage = (1.0 + record.use_count as f64).ln().min(3.0);
        let record_bonus = title_hits * 6.0
            + if record.pinned { 12.0 } else { 0.0 }
            + recency
            + usage
            + record.boost;
        for (idx, (_, counts)) in chunks.iter().enumerate() {
            let len: f64 = counts.values().sum::<u32>() as f64;
            let mut bm25 = 0.0;
            for term in query.iter() {
                let tf = counts.get(term).copied().unwrap_or(0) as f64;
                if tf == 0.0 {
                    continue;
                }
                let df = df.get(term.as_str()).copied().unwrap_or(1) as f64;
                let idf = (1.0 + (total as f64 - df + 0.5) / (df + 0.5)).ln();
                bm25 +=
                    idf * (tf * (K1 + 1.0)) / (tf + K1 * (1.0 - B + B * len / avg_len.max(1.0)));
            }
            let score = bm25 + record_bonus;
            if score > 0.0 && (bm25 > 0.0 || title_hits > 0.0 || record.pinned) {
                scored.push((doc, idx, score));
            }
        }
    }
    scored.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    let mut taken_per_record: HashMap<usize, usize> = HashMap::new();
    let mut hits = vec![];
    for (doc, idx, score) in scored {
        let taken = taken_per_record.entry(doc).or_insert(0);
        if *taken >= 2 {
            continue;
        }
        *taken += 1;
        hits.push(Hit {
            record: docs[doc].0,
            text: docs[doc].1[idx].0.clone(),
            score,
        });
        if hits.len() >= MAX_CHUNKS {
            break;
        }
    }
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hits
}

mod store;
pub use store::Store2;
#[cfg(test)]
mod tests;
