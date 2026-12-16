use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

/// Summary returned by [`assert_beads_store_invariants`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeadsStoreSummary {
    pub total_beads: usize,
    pub open_beads: usize,
    pub in_progress_beads: usize,
    pub closed_beads: usize,
    pub hooks: usize,
    pub agents: usize,
    pub memories: usize,
}

/// Asserts that every key/element present in `expected` matches `actual`
/// recursively while allowing additional fields in `actual` objects.
pub fn assert_json_subset(actual: &Value, expected: &Value) -> Result<(), String> {
    assert_json_subset_at(actual, expected, "$")
}

fn assert_json_subset_at(actual: &Value, expected: &Value, path: &str) -> Result<(), String> {
    match (actual, expected) {
        (Value::Object(a_map), Value::Object(e_map)) => {
            for (key, e_val) in e_map {
                let Some(a_val) = a_map.get(key) else {
                    return Err(format!(
                        "JSON contract mismatch at {path}.{key}: missing key (actual object: {actual})"
                    ));
                };
                assert_json_subset_at(a_val, e_val, &format!("{path}.{key}"))?;
            }
            Ok(())
        }
        (Value::Array(a_arr), Value::Array(e_arr)) => {
            if a_arr.len() < e_arr.len() {
                return Err(format!(
                    "JSON contract mismatch at {path}: expected at least {} items, got {}",
                    e_arr.len(),
                    a_arr.len()
                ));
            }
            for (idx, e_item) in e_arr.iter().enumerate() {
                assert_json_subset_at(&a_arr[idx], e_item, &format!("{path}[{idx}]"))?;
            }
            Ok(())
        }
        _ => {
            if actual == expected {
                Ok(())
            } else {
                Err(format!(
                    "JSON contract mismatch at {path}: expected {expected}, got {actual}"
                ))
            }
        }
    }
}

/// Verifies structural on-disk invariants across `.beads/`:
/// - Every line of `beads.jsonl` and `memory.jsonl` parses cleanly as JSON.
/// - Bead IDs are unique.
/// - Every active GUPP hook in `hooks.json` references an existing non-closed bead.
/// - Every agent marked `working` in `agents.json` references an existing non-closed bead.
pub fn assert_beads_store_invariants(workspace: &Path) -> Result<BeadsStoreSummary, String> {
    let dir = workspace.join(".beads");
    if !dir.is_dir() {
        return Err(format!("missing .beads directory at {}", dir.display()));
    }

    let beads_path = dir.join("beads.jsonl");
    let mut bead_statuses: HashMap<String, String> = HashMap::new();
    let mut open_beads = 0;
    let mut in_progress_beads = 0;
    let mut closed_beads = 0;

    if beads_path.exists() {
        let raw = fs::read_to_string(&beads_path)
            .map_err(|e| format!("failed reading {}: {e}", beads_path.display()))?;
        for (line_no, line) in raw.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let val: Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("corrupt JSON in beads.jsonl line {}: {e}", line_no + 1))?;
            let id = val
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("beads.jsonl line {} missing string `id`", line_no + 1))?;
            let status = val
                .get("status")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("bead {id} missing string `status`"))?;
            if bead_statuses
                .insert(id.to_owned(), status.to_owned())
                .is_some()
            {
                return Err(format!("duplicate bead id `{id}` in beads.jsonl"));
            }
            match status {
                "open" => open_beads += 1,
                "in_progress" => in_progress_beads += 1,
                "closed" => closed_beads += 1,
                _ => {}
            }
        }
    }

    // Check hooks.json: no dangling hooks pointing to missing or closed beads.
    let mut hooks_count = 0;
    let hooks_path = dir.join("hooks.json");
    if hooks_path.exists() {
        let raw = fs::read_to_string(&hooks_path)
            .map_err(|e| format!("failed reading hooks.json: {e}"))?;
        let val: Value =
            serde_json::from_str(&raw).map_err(|e| format!("corrupt JSON in hooks.json: {e}"))?;
        let mut seen_agents = HashSet::new();
        let hook_items: Vec<&Value> = if let Some(arr) = val.as_array() {
            arr.iter().collect()
        } else if let Some(map) = val.as_object() {
            map.values().collect()
        } else {
            return Err("hooks.json must be a JSON object or array".into());
        };
        for item in hook_items {
            hooks_count += 1;
            let agent = item
                .get("agent")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            if !seen_agents.insert(agent.to_owned()) {
                return Err(format!("duplicate hook entry for agent `{agent}`"));
            }
            let bead_id = item
                .get("bead_id")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("hook for agent `{agent}` missing `bead_id`"))?;
            match bead_statuses.get(bead_id).map(String::as_str) {
                None => {
                    return Err(format!(
                        "dangling GUPP hook: agent `{agent}` pinned to missing/burned bead `{bead_id}`"
                    ));
                }
                Some("closed") => {
                    return Err(format!(
                        "stale GUPP hook: agent `{agent}` still pinned to closed bead `{bead_id}`"
                    ));
                }
                _ => {}
            }
        }
    }

    // Check agents.json: no stuck working agents pointing to closed/missing beads.
    let mut agents_count = 0;
    let agents_path = dir.join("agents.json");
    if agents_path.exists() {
        let raw = fs::read_to_string(&agents_path)
            .map_err(|e| format!("failed reading agents.json: {e}"))?;
        let val: Value =
            serde_json::from_str(&raw).map_err(|e| format!("corrupt JSON in agents.json: {e}"))?;
        let agent_items: Vec<&Value> = if let Some(arr) = val.as_array() {
            arr.iter().collect()
        } else if let Some(map) = val.as_object() {
            map.values().collect()
        } else {
            return Err("agents.json must be a JSON object or array".into());
        };
        for item in agent_items {
            agents_count += 1;
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            if let Some(active_bead) = item.get("active_bead").and_then(Value::as_str) {
                match bead_statuses.get(active_bead).map(String::as_str) {
                    None => {
                        return Err(format!(
                            "roster desync: agent `{name}` references missing bead `{active_bead}`"
                        ));
                    }
                    Some("closed") => {
                        return Err(format!(
                            "roster desync: agent `{name}` still references closed bead `{active_bead}`"
                        ));
                    }
                    _ => {}
                }
            } else if status == "working" {
                return Err(format!(
                    "roster desync: agent `{name}` has status `working` with no `active_bead`"
                ));
            }
        }
    }

    // Check memory.jsonl integrity and unique keys.
    let mut memories = 0;
    let memory_path = dir.join("memory.jsonl");
    if memory_path.exists() {
        let raw = fs::read_to_string(&memory_path)
            .map_err(|e| format!("failed reading memory.jsonl: {e}"))?;
        let mut keys = HashSet::new();
        for (line_no, line) in raw.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let val: Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("corrupt JSON in memory.jsonl line {}: {e}", line_no + 1))?;
            let key = val
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("memory.jsonl line {} missing `key`", line_no + 1))?;
            if !keys.insert(key.to_owned()) {
                return Err(format!("duplicate memory key `{key}` in memory.jsonl"));
            }
            memories += 1;
        }
    }

    Ok(BeadsStoreSummary {
        total_beads: bead_statuses.len(),
        open_beads,
        in_progress_beads,
        closed_beads,
        hooks: hooks_count,
        agents: agents_count,
        memories,
    })
}
