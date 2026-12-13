//! SQLite FTS5 full-text search index over saved Velum conversation history.
//! Gives every agent `session_search` across past turns without bloating the
//! active context window.
use crate::events::AgentEvent;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    tab TEXT PRIMARY KEY,
    workspace TEXT NOT NULL,
    provider TEXT NOT NULL,
    bot_id TEXT,
    title TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    message_count INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tab TEXT NOT NULL,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL,
    content TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_tab_seq ON messages(tab, seq);
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    tab UNINDEXED,
    seq UNINDEXED,
    role UNINDEXED,
    content
);
";

pub struct SessionFtsState {
    db_path: PathBuf,
    lock: Mutex<()>,
}

#[derive(Clone)]
struct ExtractedMessage {
    role: &'static str,
    content: String,
}

fn extract_messages(events: &[AgentEvent]) -> (String, Vec<ExtractedMessage>) {
    let mut title = String::new();
    let mut messages: Vec<ExtractedMessage> = Vec::new();
    let mut assistant_buf = String::new();

    let flush_assistant = |buf: &mut String, out: &mut Vec<ExtractedMessage>| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            out.push(ExtractedMessage {
                role: "assistant",
                content: trimmed.chars().take(16_000).collect(),
            });
        }
        buf.clear();
    };

    for event in events {
        match event {
            AgentEvent::TurnStart { prompt, .. } => {
                flush_assistant(&mut assistant_buf, &mut messages);
                let trimmed = prompt.trim();
                if !trimmed.is_empty() {
                    if title.is_empty() {
                        title = trimmed
                            .lines()
                            .next()
                            .unwrap_or(trimmed)
                            .chars()
                            .take(100)
                            .collect();
                    }
                    messages.push(ExtractedMessage {
                        role: "user",
                        content: trimmed.chars().take(8_000).collect(),
                    });
                }
            }
            AgentEvent::UserMessage { text } => {
                flush_assistant(&mut assistant_buf, &mut messages);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    messages.push(ExtractedMessage {
                        role: "user",
                        content: trimmed.chars().take(8_000).collect(),
                    });
                }
            }
            AgentEvent::AssistantDelta { text } => {
                if assistant_buf.len() < 32_000 {
                    assistant_buf.push_str(text);
                }
            }
            AgentEvent::TurnEnd { text, .. } => {
                if assistant_buf.trim().is_empty() {
                    if let Some(t) = text {
                        assistant_buf.push_str(t);
                    }
                }
                flush_assistant(&mut assistant_buf, &mut messages);
            }
            _ => {}
        }
    }
    flush_assistant(&mut assistant_buf, &mut messages);
    if title.is_empty() {
        title = "Untitled session".into();
    }
    (title, messages)
}

fn sanitize_fts_query(raw: &str) -> String {
    let terms: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::trim)
        .filter(|s| s.len() >= 2)
        .take(12)
        .map(|term| format!("\"{}\"", term.replace('"', "")))
        .collect();
    terms.join(" OR ")
}

impl SessionFtsState {
    pub fn open(db_path: PathBuf) -> Self {
        let state = Self {
            db_path,
            lock: Mutex::new(()),
        };
        let _ = state.with_conn(|_| Ok(()));
        state
    }

    fn with_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(parent) = self.db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut conn = Connection::open(&self.db_path).map_err(|e| e.to_string())?;
        conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        f(&mut conn)
    }

    /// Re-index one saved conversation snapshot cleanly inside a transaction.
    pub fn index_saved(
        &self,
        tab: &str,
        workspace: &str,
        provider: &str,
        bot_id: Option<&str>,
        events: &[AgentEvent],
    ) {
        let (title, messages) = extract_messages(events);
        if messages.is_empty() {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        let _ = self.with_conn(|conn| {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM messages WHERE tab = ?1", params![tab])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM messages_fts WHERE tab = ?1", params![tab])
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO sessions (tab, workspace, provider, bot_id, title, updated_at, message_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(tab) DO UPDATE SET
                   workspace = excluded.workspace,
                   provider = excluded.provider,
                   bot_id = excluded.bot_id,
                   title = excluded.title,
                   updated_at = excluded.updated_at,
                   message_count = excluded.message_count",
                params![
                    tab,
                    workspace,
                    provider,
                    bot_id,
                    title,
                    now,
                    messages.len() as i64
                ],
            )
            .map_err(|e| e.to_string())?;
            for (seq, msg) in messages.iter().enumerate() {
                tx.execute(
                    "INSERT INTO messages (tab, seq, role, content) VALUES (?1, ?2, ?3, ?4)",
                    params![tab, seq as i64, msg.role, msg.content],
                )
                .map_err(|e| e.to_string())?;
                tx.execute(
                    "INSERT INTO messages_fts (tab, seq, role, content) VALUES (?1, ?2, ?3, ?4)",
                    params![tab, seq as i64, msg.role, msg.content],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(())
        });
    }

    pub fn remove_tab(&self, tab: &str) {
        let _ = self.with_conn(|conn| {
            let _ = conn.execute("DELETE FROM sessions WHERE tab = ?1", params![tab]);
            let _ = conn.execute("DELETE FROM messages WHERE tab = ?1", params![tab]);
            let _ = conn.execute("DELETE FROM messages_fts WHERE tab = ?1", params![tab]);
            Ok(())
        });
    }

    /// Backfill existing history JSON files if the FTS index is empty.
    pub fn backfill_from_dir(&self, history_dir: &Path) {
        let is_empty = self
            .with_conn(|conn| {
                let count: i64 = conn
                    .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
                    .unwrap_or(0);
                Ok(count == 0)
            })
            .unwrap_or(false);
        if !is_empty || !history_dir.is_dir() {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(history_dir) {
            for entry in entries.flatten().take(200) {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Some(tab) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if tab == "desktop" {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                if bytes.len() > 4 * 1024 * 1024 {
                    continue;
                }
                let Ok(saved) = serde_json::from_slice::<crate::history::Saved>(&bytes) else {
                    continue;
                };
                self.index_saved(
                    tab,
                    &saved.workspace,
                    saved.provider.label(),
                    saved.bot_id.as_deref(),
                    &saved.events,
                );
            }
        }
    }

    /// Full-text search across indexed sessions (returns top matching snippets).
    pub fn search(
        &self,
        query: &str,
        workspace_filter: Option<&str>,
        limit: usize,
    ) -> Result<Value, String> {
        let limit = limit.clamp(1, 20) as i64;
        let fts_query = sanitize_fts_query(query);
        self.with_conn(|conn| {
            if fts_query.is_empty() {
                // Recent sessions listing when query is blank.
                let mut results = Vec::new();
                let mut stmt = conn
                    .prepare(
                        "SELECT tab, workspace, provider, bot_id, title, updated_at, message_count
                         FROM sessions
                         WHERE (?1 IS NULL OR workspace = ?1)
                         ORDER BY updated_at DESC
                         LIMIT ?2",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![workspace_filter, limit], |r| {
                        Ok(json!({
                            "session_id": r.get::<_, String>(0)?,
                            "workspace": r.get::<_, String>(1)?,
                            "provider": r.get::<_, String>(2)?,
                            "bot_id": r.get::<_, Option<String>>(3)?,
                            "title": r.get::<_, String>(4)?,
                            "updated_at": r.get::<_, i64>(5)?,
                            "message_count": r.get::<_, i64>(6)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?;
                for row in rows.flatten() {
                    results.push(row);
                }
                return Ok(json!({ "matches": results, "mode": "recent" }));
            }

            let mut stmt = conn
                .prepare(
                    "SELECT f.tab, f.seq, f.role,
                            snippet(messages_fts, 3, '[', ']', '…', 28) AS excerpt,
                            s.title, s.workspace, s.provider, s.updated_at,
                            bm25(messages_fts) AS rank
                     FROM messages_fts f
                     JOIN sessions s ON s.tab = f.tab
                     WHERE messages_fts MATCH ?1
                       AND (?2 IS NULL OR s.workspace = ?2)
                     ORDER BY rank
                     LIMIT ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![fts_query, workspace_filter, limit], |r| {
                    Ok(json!({
                        "session_id": r.get::<_, String>(0)?,
                        "seq": r.get::<_, i64>(1)?,
                        "role": r.get::<_, String>(2)?,
                        "excerpt": r.get::<_, String>(3)?,
                        "title": r.get::<_, String>(4)?,
                        "workspace": r.get::<_, String>(5)?,
                        "provider": r.get::<_, String>(6)?,
                        "updated_at": r.get::<_, i64>(7)?,
                    }))
                })
                .map_err(|e| e.to_string())?;
            let mut matches = Vec::new();
            for row in rows.flatten() {
                matches.push(row);
            }
            Ok(json!({ "matches": matches, "mode": "fts5", "query": query }))
        })
    }

    /// Read a window of messages from one indexed session by `session_id` (tab).
    pub fn read_session(
        &self,
        session_id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value, String> {
        let limit = limit.clamp(1, 40) as i64;
        let offset = offset as i64;
        self.with_conn(|conn| {
            let meta = conn
                .query_row(
                    "SELECT workspace, provider, bot_id, title, updated_at, message_count
                     FROM sessions WHERE tab = ?1",
                    params![session_id],
                    |r| {
                        Ok(json!({
                            "session_id": session_id,
                            "workspace": r.get::<_, String>(0)?,
                            "provider": r.get::<_, String>(1)?,
                            "bot_id": r.get::<_, Option<String>>(2)?,
                            "title": r.get::<_, String>(3)?,
                            "updated_at": r.get::<_, i64>(4)?,
                            "message_count": r.get::<_, i64>(5)?,
                        }))
                    },
                )
                .map_err(|_| format!("Session '{session_id}' not found in transcript index."))?;

            let mut stmt = conn
                .prepare(
                    "SELECT seq, role, content FROM messages
                     WHERE tab = ?1
                     ORDER BY seq ASC
                     LIMIT ?2 OFFSET ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![session_id, limit, offset], |r| {
                    Ok(json!({
                        "seq": r.get::<_, i64>(0)?,
                        "role": r.get::<_, String>(1)?,
                        "content": r.get::<_, String>(2)?,
                    }))
                })
                .map_err(|e| e.to_string())?;
            let mut messages = Vec::new();
            for row in rows.flatten() {
                messages.push(row);
            }
            Ok(json!({
                "session": meta,
                "offset": offset,
                "messages": messages,
            }))
        })
    }
}

pub fn setup(app: &crate::AppHandle) {
    let root = crate::paths::config_dir_override()
        .unwrap_or_else(|| app.path().app_config_dir().expect("app config directory"));
    let state = SessionFtsState::open(root.join("sessions_fts.db"));
    state.backfill_from_dir(&root.join("history"));
    app.manage(state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_and_searches_transcripts_via_fts5() {
        let dir = std::env::temp_dir().join(format!("velum-fts-{}", uuid::Uuid::new_v4()));
        let fts = SessionFtsState::open(dir.join("sessions_fts.db"));
        let events = vec![
            AgentEvent::TurnStart {
                prompt: "Fix demand-driven vsync on Windows 240Hz display".into(),
                remote: false,
                queued: false,
            },
            AgentEvent::AssistantDelta {
                text: "Patched frame_waker in gpui-pre-windows to idle at 0.0% CPU.".into(),
            },
            AgentEvent::TurnEnd {
                status: "completed".into(),
                text: None,
                reason: None,
            },
        ];
        fts.index_saved("tab-1", "C:/repo/velum", "Claude", None, &events);

        let found = fts
            .search("frame_waker vsync", Some("C:/repo/velum"), 5)
            .unwrap();
        let matches = found["matches"].as_array().unwrap();
        assert!(!matches.is_empty());
        assert_eq!(matches[0]["session_id"], "tab-1");

        let read = fts.read_session("tab-1", 0, 10).unwrap();
        assert_eq!(read["messages"].as_array().unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
