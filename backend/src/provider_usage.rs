//! Provider counters are separate from Velum's approximate memory-token count.
//! Never use cumulative billable tokens as the current context occupancy.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, LazyLock, Mutex},
    time::{Duration, Instant},
};

const MAX_COUNTER: u64 = 9_007_199_254_740_991;
const TAIL_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TurnUsage {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub elapsed_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used_tokens: u64,
    pub window_tokens: Option<u64>,
    pub measured_at: i64,
    /// True when `used_tokens` is a clearly-marked provider-side estimate
    /// rather than an exact reported snapshot (Muse reports per-step input
    /// sizes but no window capacity). Absent/false keeps the exact meaning.
    #[serde(default)]
    pub estimated: bool,
}

pub struct CodexUsage {
    pub context: ContextUsage,
    pub total: Option<TurnUsage>,
}

impl TurnUsage {
    pub fn zero() -> Self {
        Self {
            input_tokens: Some(0),
            cached_input_tokens: Some(0),
            output_tokens: Some(0),
            reasoning_output_tokens: Some(0),
            elapsed_ms: None,
        }
    }

    /// Session totals are monotonic. A reset or missing baseline makes the
    /// rate unavailable rather than counting earlier turns again.
    pub fn since(&self, baseline: &Self, elapsed_ms: u64) -> Self {
        fn delta(current: Option<u64>, previous: Option<u64>) -> Option<u64> {
            current?.checked_sub(previous?)
        }
        Self {
            input_tokens: delta(self.input_tokens, baseline.input_tokens),
            cached_input_tokens: delta(self.cached_input_tokens, baseline.cached_input_tokens),
            output_tokens: delta(self.output_tokens, baseline.output_tokens),
            reasoning_output_tokens: delta(
                self.reasoning_output_tokens,
                baseline.reasoning_output_tokens,
            ),
            elapsed_ms: Some(elapsed_ms),
        }
    }

    pub fn add(&self, other: &Self) -> Self {
        fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            a?.checked_add(b?).filter(|n| *n <= MAX_COUNTER)
        }
        Self {
            input_tokens: sum(self.input_tokens, other.input_tokens),
            cached_input_tokens: sum(self.cached_input_tokens, other.cached_input_tokens),
            output_tokens: sum(self.output_tokens, other.output_tokens),
            reasoning_output_tokens: sum(
                self.reasoning_output_tokens,
                other.reasoning_output_tokens,
            ),
            elapsed_ms: None,
        }
    }
}

fn counter(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n <= MAX_COUNTER)
}

/// Normalize provider counters. Their scope comes from the containing event;
/// cumulative totals need a baseline before they can describe a single turn.
pub fn codex_turn(value: &Value) -> Option<TurnUsage> {
    let usage = TurnUsage {
        input_tokens: counter(&value["input_tokens"]),
        cached_input_tokens: counter(&value["cached_input_tokens"]),
        output_tokens: counter(&value["output_tokens"]),
        reasoning_output_tokens: counter(&value["reasoning_output_tokens"]),
        elapsed_ms: None,
    };
    (usage.input_tokens.is_some() || usage.output_tokens.is_some()).then_some(usage)
}

/// Some exec versions return session totals on resume. Subtract the launch
/// baseline only when completion counters match the retained session totals;
/// otherwise preserve the documented per-turn completion counters.
pub fn codex_completion(
    reported: &TurnUsage,
    total: Option<&TurnUsage>,
    baseline: Option<&TurnUsage>,
    elapsed_ms: u64,
) -> TurnUsage {
    if let Some(total) = total.filter(|total| {
        reported.input_tokens.is_some()
            && reported.output_tokens.is_some()
            && reported.input_tokens == total.input_tokens
            && reported.output_tokens == total.output_tokens
    }) {
        return total.since(baseline.unwrap_or(&TurnUsage::default()), elapsed_ms);
    }
    let mut usage = reported.clone();
    usage.elapsed_ms = Some(elapsed_ms);
    usage
}

pub fn antigravity_step(value: &Value) -> Option<TurnUsage> {
    let usage = TurnUsage {
        input_tokens: counter(&value["input_tokens"]),
        cached_input_tokens: counter(&value["cache_read_tokens"]),
        output_tokens: counter(&value["output_tokens"]),
        reasoning_output_tokens: counter(&value["thinking_tokens"]),
        elapsed_ms: None,
    };
    (usage.input_tokens.is_some() || usage.output_tokens.is_some()).then_some(usage)
}

/// `opencode run --format json` step-finish `tokens` shape.
pub fn opencode_step(value: &Value) -> Option<TurnUsage> {
    let tokens = &value["tokens"];
    let usage = TurnUsage {
        input_tokens: counter(&tokens["input"]),
        cached_input_tokens: counter(&tokens["cache"]["read"]),
        output_tokens: counter(&tokens["output"]),
        reasoning_output_tokens: counter(&tokens["reasoning"]),
        elapsed_ms: None,
    };
    (usage.input_tokens.is_some() || usage.output_tokens.is_some()).then_some(usage)
}

pub fn claude_turn(value: &Value) -> Option<TurnUsage> {
    let source = if value["usage"].is_object() {
        &value["usage"]
    } else {
        value
    };
    let usage = TurnUsage {
        input_tokens: counter(&source["input_tokens"]),
        cached_input_tokens: counter(&source["cache_read_input_tokens"]),
        output_tokens: counter(&source["output_tokens"]),
        reasoning_output_tokens: None,
        elapsed_ms: counter(&value["duration_ms"]).filter(|ms| *ms > 0),
    };
    (usage.input_tokens.is_some()
        || usage.cached_input_tokens.is_some()
        || usage.output_tokens.is_some())
    .then_some(usage)
}

pub fn muse_session_file(session: &str) -> Option<PathBuf> {
    uuid::Uuid::parse_str(session).ok()?;
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::pty::home_dir().join(".local").join("share"));
    fn find(root: &Path, session: &str, depth: usize, budget: &mut usize) -> Option<PathBuf> {
        if fs::symlink_metadata(root).ok()?.file_type().is_symlink() {
            return None;
        }
        for entry in fs::read_dir(root).ok()?.flatten() {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            if entry.file_name() == session {
                let path = entry.path().join("session.jsonl");
                if fs::symlink_metadata(&path)
                    .ok()
                    .is_some_and(|m| m.file_type().is_file())
                {
                    return Some(path);
                }
            } else if depth > 0 {
                if let Some(path) = find(&entry.path(), session, depth - 1, budget) {
                    return Some(path);
                }
            }
        }
        None
    }
    find(&data.join("muse").join("sessions"), session, 3, &mut 30_000)
}

/// Muse exec omits usage on stdout. Read only this run's model_completed
/// counters from its retained session, starting at the pre-launch file size.
/// The reader is incremental and skips oversized non-usage records.
pub struct MuseUsage {
    offset: u64,
    partial: Vec<u8>,
    oversized: bool,
    seen: HashSet<String>,
    usage: Option<TurnUsage>,
    /// High-water mark of this run's per-step `input_tokens`. Each step's
    /// input already contains the conversation history, so the maximum is
    /// the closest observable proxy for current context occupancy.
    max_input: Option<u64>,
}
impl MuseUsage {
    pub fn new(offset: u64) -> Self {
        Self {
            offset,
            partial: Vec::new(),
            oversized: false,
            seen: HashSet::new(),
            usage: None,
            max_input: None,
        }
    }
    /// Labeled context estimate for the usage strip. The retained schema
    /// reports no window capacity, so `window_tokens` stays `None` and the
    /// snapshot is flagged `estimated`; the UI must say so, never show a %.
    pub fn context_estimate(&self) -> Option<ContextUsage> {
        self.max_input.map(|used_tokens| ContextUsage {
            used_tokens,
            window_tokens: None,
            measured_at: chrono::Utc::now().timestamp_millis(),
            estimated: true,
        })
    }
    pub fn finish(&mut self, path: &Path, session: &str, run: &str) -> Option<TurnUsage> {
        let length = fs::metadata(path).ok()?.len();
        let mut usage = self.poll(path, session, run);
        while self.offset < length {
            let before = self.offset;
            usage = self.poll(path, session, run);
            if self.offset == before {
                return None;
            }
        }
        usage
    }
    pub fn poll(&mut self, path: &Path, session: &str, run: &str) -> Option<TurnUsage> {
        let mut file = fs::File::open(path).ok()?;
        // A replaced/truncated file cannot preserve an earlier byte position.
        // Run and record IDs still prevent old turns and duplicates being counted.
        if file.metadata().ok()?.len() < self.offset {
            self.offset = 0;
            self.partial.clear();
            self.oversized = false;
        }
        file.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut bytes = Vec::new();
        file.take(5 * 1024 * 1024).read_to_end(&mut bytes).ok()?;
        self.offset += bytes.len() as u64;
        for byte in bytes {
            if byte == b'\n' {
                if !self.oversized {
                    self.observe(session, run);
                }
                self.partial.clear();
                self.oversized = false;
            } else if !self.oversized {
                if self.partial.len() >= 1024 * 1024 {
                    self.partial.clear();
                    self.oversized = true;
                } else {
                    self.partial.push(byte);
                }
            }
        }
        self.usage.clone()
    }
    fn observe(&mut self, session: &str, run: &str) {
        let Ok(value) = serde_json::from_slice::<Value>(&self.partial) else {
            return;
        };
        if value["payload_type"] != "runtime.session"
            || value["stream"]["kind"] != "session"
            || value["stream"]["id"] != session
            || value["payload"]["run_id"] != run
            || value["payload"]["event"]["kind"] != "model_completed"
        {
            return;
        }
        let record_id = value["payload"]["source_run_record_id"]
            .as_str()
            .or_else(|| value["id"].as_str());
        let Some(record_id) = record_id.filter(|id| uuid::Uuid::parse_str(id).is_ok()) else {
            return;
        };
        let value = &value["payload"]["event"]["usage"];
        let usage = TurnUsage {
            input_tokens: counter(&value["input_tokens"]),
            cached_input_tokens: counter(&value["cached_tokens"])
                .or_else(|| counter(&value["cache_read_tokens"])),
            output_tokens: counter(&value["output_tokens"]),
            reasoning_output_tokens: counter(&value["reasoning_tokens"]),
            elapsed_ms: None,
        };
        if usage.input_tokens.is_none() && usage.output_tokens.is_none() {
            return;
        }
        if self.seen.len() >= 100_000 || !self.seen.insert(record_id.to_owned()) {
            return;
        }
        if let Some(input) = usage.input_tokens {
            self.max_input = Some(self.max_input.map_or(input, |mark| mark.max(input)));
        }
        self.usage = Some(
            self.usage
                .as_ref()
                .map(|prior| prior.add(&usage))
                .unwrap_or(usage),
        );
    }
}

/// Locate only the UUID returned by the active provider. Bound the search,
/// do not traverse symlinks, and never select a different recent thread.
pub fn codex_session_file(session: &str) -> Option<PathBuf> {
    uuid::Uuid::parse_str(session).ok()?;
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::pty::home_dir().join(".codex"));
    let suffix = format!("-{session}.jsonl");
    fn find(root: &Path, suffix: &str, depth: usize, budget: &mut usize) -> Option<PathBuf> {
        for entry in fs::read_dir(root).ok()?.flatten() {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_file() && entry.file_name().to_string_lossy().ends_with(suffix) {
                return Some(entry.path());
            }
            if kind.is_dir() && depth > 0 {
                if let Some(path) = find(&entry.path(), suffix, depth - 1, budget) {
                    return Some(path);
                }
            }
        }
        None
    }
    find(&home.join("sessions"), &suffix, 3, &mut 30_000)
}

/// Read a bounded tail, retaining only numeric token metadata. The snapshot
/// must belong to this turn; old model/window values cannot revive a reset.
pub fn codex_usage(path: &Path, since_ms: i64) -> Option<CodexUsage> {
    let mut file = fs::File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes).ok()?;
    let mut latest = None;
    for (index, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if index == 0 && start > 0 {
            continue; // The first record may begin outside the bounded tail.
        }
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if value["type"] != "event_msg" || value["payload"]["type"] != "token_count" {
            continue;
        }
        let Some(stamp) = value["timestamp"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        else {
            continue;
        };
        let measured_at = stamp.timestamp_millis();
        if measured_at < since_ms {
            continue;
        }
        let info = &value["payload"]["info"];
        let last = &info["last_token_usage"];
        // The provider includes reasoning within output/total; never add it twice.
        let used = counter(&last["total_tokens"]).or_else(|| {
            counter(&last["input_tokens"])?
                .checked_add(counter(&last["output_tokens"])?)
                .filter(|n| *n <= MAX_COUNTER)
        });
        if let Some(used_tokens) = used {
            latest = Some(CodexUsage {
                context: ContextUsage {
                    used_tokens,
                    window_tokens: counter(&info["model_context_window"]).filter(|n| *n > 0),
                    measured_at,
                    estimated: false,
                },
                total: codex_turn(&info["total_token_usage"]),
            });
        }
    }
    latest
}

/// Account-level remaining quota & rate-limit windows for a signed-in provider.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderQuota {
    pub provider: crate::providers::Provider,
    /// Account/subscription plan label when reported (e.g. "Pro Lite", "Pro", "Plus").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Overall status ("ok", "warning", "limited", "passive", "unsupported", "error").
    #[serde(default)]
    pub status: String,
    /// Usage/quota windows with utilization (`0.0..=1.0`, so `1.0 - utilization` is remaining).
    #[serde(default)]
    pub windows: Vec<crate::events::LimitWindow>,
    /// Optional credit balance summary (e.g. "Unlimited credits", "$12.50 credits").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<String>,
    /// Optional human-readable note when quota isn't directly queryable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Unix epoch milliseconds when this snapshot was measured.
    #[serde(default)]
    pub fetched_at_ms: i64,
}

static QUOTAS: LazyLock<Mutex<HashMap<crate::providers::Provider, (Instant, ProviderQuota)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn format_window_name(window_mins: Option<u64>, fallback: &str) -> String {
    match window_mins {
        Some(m) if (240..=360).contains(&m) => "5h".into(),
        Some(m) if (1_300..=1_560).contains(&m) => "Daily".into(),
        Some(m) if (9_000..=11_000).contains(&m) => "Weekly".into(),
        Some(m) if m >= 1_440 && m % 1_440 == 0 => format!("{}d", m / 1_440),
        Some(m) if m >= 60 && m % 60 == 0 => format!("{}h", m / 60),
        Some(m) if m > 0 => format!("{m}m"),
        _ => fallback.into(),
    }
}

fn format_plan_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(match trimmed.to_ascii_lowercase().as_str() {
        "prolite" | "pro_lite" | "pro-lite" => "Pro Lite".into(),
        "plus" => "Plus".into(),
        "pro" => "Pro".into(),
        "team" => "Team".into(),
        "enterprise" => "Enterprise".into(),
        "free" => "Free".into(),
        _ => trimmed.to_owned(),
    })
}

fn parse_codex_window(
    window: &Value,
    fallback_name: &str,
    group: Option<String>,
) -> Option<crate::events::LimitWindow> {
    if !window.is_object() {
        return None;
    }
    let used_pct = window["usedPercent"]
        .as_f64()
        .or_else(|| window["used_percent"].as_f64())
        .filter(|v| v.is_finite() && *v >= 0.0)?;
    let window_minutes = window["windowDurationMins"]
        .as_u64()
        .or_else(|| window["window_duration_mins"].as_u64())
        .filter(|v| *v > 0);
    let resets_at = window["resetsAt"]
        .as_i64()
        .or_else(|| window["resets_at"].as_i64())
        .filter(|v| *v > 0);
    Some(crate::events::LimitWindow {
        name: format_window_name(window_minutes, fallback_name),
        utilization: Some((used_pct / 100.0).clamp(0.0, 1.0)),
        resets_at,
        group,
        window_minutes,
    })
}

/// Parses Codex `account/rateLimits/read` results and `account/rateLimits/updated`
/// notification payloads into normalized `LimitWindow`s + plan/credits metadata.
pub fn parse_codex_rate_limits(
    value: &Value,
) -> (
    String,
    Option<String>,
    Option<String>,
    Vec<crate::events::LimitWindow>,
) {
    let root = if value["rateLimits"].is_object() {
        &value["rateLimits"]
    } else if value["rate_limits"].is_object() {
        &value["rate_limits"]
    } else {
        value
    };
    let mut windows = Vec::new();
    let default_group = root["limitName"]
        .as_str()
        .or_else(|| root["normalModelSlug"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(w) = parse_codex_window(&root["primary"], "Primary", default_group.clone()) {
        windows.push(w);
    }
    if let Some(w) = parse_codex_window(&root["secondary"], "Secondary", default_group) {
        windows.push(w);
    }
    // Include any additional model-specific buckets from `rateLimitsByLimitId`.
    if let Some(by_id) = value["rateLimitsByLimitId"].as_object() {
        let primary_id = root["limitId"].as_str().unwrap_or("codex");
        for (limit_id, entry) in by_id.iter().take(8) {
            if limit_id == primary_id {
                continue;
            }
            let group = entry["limitName"]
                .as_str()
                .or_else(|| entry["normalModelSlug"].as_str())
                .unwrap_or(limit_id)
                .trim()
                .to_owned();
            let group = (!group.is_empty()).then_some(group);
            if let Some(w) = parse_codex_window(&entry["primary"], "Primary", group.clone()) {
                windows.push(w);
            }
            if let Some(w) = parse_codex_window(&entry["secondary"], "Secondary", group) {
                windows.push(w);
            }
        }
    }
    let plan = root["planType"]
        .as_str()
        .or_else(|| root["plan_type"].as_str())
        .and_then(format_plan_label);
    let credits = if root["credits"].is_object() {
        let c = &root["credits"];
        if c["unlimited"].as_bool() == Some(true) {
            Some("Unlimited credits".into())
        } else if c["hasCredits"].as_bool() == Some(true) {
            c["balance"]
                .as_str()
                .map(str::trim)
                .filter(|b| !b.is_empty() && *b != "0")
                .map(|b| format!("Credits: {b}"))
        } else {
            None
        }
    } else {
        None
    };
    let limited = root["spendControlReached"].as_bool() == Some(true)
        || !root["rateLimitReachedType"].is_null()
        || value["ordinaryUsageAllowed"].as_bool() == Some(false)
        || windows
            .iter()
            .filter_map(|w| w.utilization)
            .any(|u| u >= 0.995);
    let warning = !limited
        && windows
            .iter()
            .filter_map(|w| w.utilization)
            .any(|u| u >= 0.75);
    let status = if limited {
        "limited"
    } else if warning {
        "warning"
    } else if !windows.is_empty() {
        "ok"
    } else {
        "unavailable"
    }
    .to_owned();
    (status, plan, credits, windows)
}

/// Parses `agy usage --json` into a normalized `ProviderQuota`.
pub fn parse_agy_usage_json(output: &str) -> Result<ProviderQuota, String> {
    let value: Value =
        serde_json::from_str(output).map_err(|_| "Antigravity returned invalid usage JSON.")?;
    let groups = value["command"]["data"]["groups"]
        .as_array()
        .ok_or("Antigravity usage response had no quota groups.")?;
    let mut windows = Vec::new();
    for group in groups.iter().take(8) {
        let group_name = group["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        for bucket in group["buckets"].as_array().into_iter().flatten().take(8) {
            let Some(remaining) = bucket["remaining_fraction"]
                .as_f64()
                .filter(|v| v.is_finite())
            else {
                continue;
            };
            let utilization = (1.0 - remaining).clamp(0.0, 1.0);
            let raw_window = bucket["window"].as_str().unwrap_or_default();
            let (name, window_minutes) = match raw_window.to_ascii_lowercase().as_str() {
                "5h" | "five_hour" => ("5h".to_owned(), Some(300)),
                "weekly" | "7d" | "seven_day" => ("Weekly".to_owned(), Some(10_080)),
                "daily" | "24h" => ("Daily".to_owned(), Some(1_440)),
                _ => {
                    let fallback = bucket["name"]
                        .as_str()
                        .unwrap_or("Usage")
                        .trim()
                        .to_owned();
                    (fallback, None)
                }
            };
            let resets_at = bucket["reset_time"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp());
            windows.push(crate::events::LimitWindow {
                name,
                utilization: Some(utilization),
                resets_at,
                group: group_name.clone(),
                window_minutes,
            });
        }
    }
    let status = if windows
        .iter()
        .filter_map(|w| w.utilization)
        .any(|u| u >= 0.995)
    {
        "limited"
    } else if windows
        .iter()
        .filter_map(|w| w.utilization)
        .any(|u| u >= 0.75)
    {
        "warning"
    } else if !windows.is_empty() {
        "ok"
    } else {
        "unavailable"
    }
    .to_owned();
    Ok(ProviderQuota {
        provider: crate::providers::Provider::Antigravity,
        plan: None,
        status,
        windows,
        credits: None,
        note: None,
        fetched_at_ms: chrono::Utc::now().timestamp_millis(),
    })
}

/// Parses `muse usage --json` into a normalized `ProviderQuota`.
pub fn parse_muse_usage_json(output: &str) -> Result<ProviderQuota, String> {
    let value: Value =
        serde_json::from_str(output).map_err(|_| "Muse returned invalid usage JSON.")?;
    let mut windows = Vec::new();
    let allowance = &value["allowance"];
    if let Some(arr) = allowance.as_array().or_else(|| allowance["windows"].as_array()) {
        for item in arr.iter().take(8) {
            let name = item["name"]
                .as_str()
                .or_else(|| item["window"].as_str())
                .unwrap_or("Allowance")
                .to_owned();
            let util = item["utilization"]
                .as_f64()
                .or_else(|| item["usedFraction"].as_f64())
                .or_else(|| item["usedPercent"].as_f64().map(|p| p / 100.0))
                .or_else(|| item["remainingFraction"].as_f64().map(|r| 1.0 - r))
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0.0, 1.0));
            let resets_at = item["resetsAt"]
                .as_i64()
                .or_else(|| item["resets_at"].as_i64())
                .or_else(|| {
                    item["resetTime"]
                        .as_str()
                        .or_else(|| item["reset_time"].as_str())
                        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                        .map(|dt| dt.timestamp())
                });
            if util.is_some() {
                windows.push(crate::events::LimitWindow {
                    name,
                    utilization: util,
                    resets_at,
                    group: None,
                    window_minutes: None,
                });
            }
        }
    }
    let note = if windows.is_empty() {
        value["hint"]
            .as_str()
            .or_else(|| value["reason"].as_str())
            .map(str::to_owned)
    } else {
        None
    };
    let status = if !windows.is_empty() {
        "ok"
    } else {
        "passive"
    }
    .to_owned();
    Ok(ProviderQuota {
        provider: crate::providers::Provider::Muse,
        plan: None,
        status,
        windows,
        credits: None,
        note,
        fetched_at_ms: chrono::Utc::now().timestamp_millis(),
    })
}

fn spawn_cli_command(path: &Path) -> Command {
    let mut cmd = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ps1"))
    {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(path);
        c
    } else {
        Command::new(path)
    };
    cmd.current_dir(crate::pty::home_dir())
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

fn run_cli_stdout(path: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut cmd = spawn_cli_command(path);
    cmd.args(args);
    let mut child = crate::child_process::Child::spawn(&mut cmd)
        .map_err(|_| "Could not launch provider CLI for usage check.")?;
    let mut out = child
        .stdout
        .take()
        .ok_or("Provider usage output unavailable.")?
        .take(512 * 1024);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut data = String::new();
        let _ = out.read_to_string(&mut data);
        let _ = tx.send(data);
    });
    let deadline = Instant::now() + timeout;
    let output = rx
        .recv_timeout(timeout)
        .map_err(|_| "Provider usage check timed out.")?;
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|_| "Provider usage check failed.")?
        {
            if !status.success() && output.trim().is_empty() {
                return Err("Provider usage check exited with an error.".into());
            }
            return Ok(output);
        }
        if Instant::now() >= deadline {
            return Err("Provider usage check timed out.".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn fetch_codex_quota(path: &Path) -> Result<ProviderQuota, String> {
    let mut cmd = spawn_cli_command(path);
    cmd.args(["app-server", "--stdio"]).stdin(Stdio::piped());
    let mut child = crate::child_process::Child::spawn(&mut cmd)
        .map_err(|_| "Could not start Codex for rate-limit check.")?;
    let mut input = child
        .stdin
        .take()
        .ok_or("Codex usage input unavailable.")?;
    let out = child
        .stdout
        .take()
        .ok_or("Codex usage output unavailable.")?;
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(out.take(1024 * 1024))
            .lines()
            .take(500)
            .map_while(Result::ok)
        {
            if line.len() > 512 * 1024 {
                break;
            }
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                if tx.send(value).is_err() {
                    break;
                }
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut send = |v: Value| -> Result<(), String> {
        writeln!(input, "{v}")
            .and_then(|_| input.flush())
            .map_err(|_| "Codex usage request closed unexpectedly.".to_owned())
    };
    let recv_id = |id: u64| -> Result<Value, String> {
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err("Codex usage request timed out.".into());
            }
            let msg = rx
                .recv_timeout(rem)
                .map_err(|_| "Codex usage request timed out.".to_owned())?;
            if msg["id"].as_u64() == Some(id) {
                if msg.get("error").is_some() {
                    return Err("Codex account rate limits are unavailable.".into());
                }
                return Ok(msg["result"].clone());
            }
        }
    };
    send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"clientInfo":{"name":"velum_code","title":"Velum Code","version":env!("CARGO_PKG_VERSION")}}}))?;
    let _ = recv_id(0)?;
    send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))?;
    send(json!({"jsonrpc":"2.0","id":1,"method":"account/rateLimits/read","params":{}}))?;
    let result = recv_id(1)?;
    drop(input);
    let _ = child.kill();
    let (status, plan, credits, windows) = parse_codex_rate_limits(&result);
    Ok(ProviderQuota {
        provider: crate::providers::Provider::Codex,
        plan,
        status,
        windows,
        credits,
        note: None,
        fetched_at_ms: chrono::Utc::now().timestamp_millis(),
    })
}

/// Fetches account-level remaining usage / quota windows for `provider`,
/// caching successful snapshots for 60 seconds unless `refresh` is true.
pub fn provider_quota(provider: crate::providers::Provider, refresh: bool) -> ProviderQuota {
    use crate::providers::Provider;
    if !refresh {
        if let Some((at, cached)) = QUOTAS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&provider)
        {
            if at.elapsed() < Duration::from_secs(60) {
                return cached.clone();
            }
        }
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let result = match provider {
        Provider::Codex => match provider.resolve() {
            Some(path) => fetch_codex_quota(&path),
            None => Err("Codex CLI is not installed.".into()),
        },
        Provider::Antigravity => match provider.resolve() {
            Some(path) => run_cli_stdout(&path, &["usage", "--json"], Duration::from_secs(12))
                .and_then(|out| parse_agy_usage_json(&out)),
            None => Err("Antigravity CLI is not installed.".into()),
        },
        Provider::Muse => match provider.resolve() {
            Some(path) => run_cli_stdout(&path, &["usage", "--json"], Duration::from_secs(10))
                .and_then(|out| parse_muse_usage_json(&out)),
            None => Err("Muse CLI is not installed.".into()),
        },
        Provider::Claude => Ok(ProviderQuota {
            provider,
            plan: None,
            status: "passive".into(),
            windows: Vec::new(),
            credits: None,
            note: Some("Claude reports 5h & weekly usage automatically during turns.".into()),
            fetched_at_ms: now_ms,
        }),
        Provider::Bonsai | Provider::SillyTavern => Ok(ProviderQuota {
            provider,
            plan: None,
            status: "unsupported".into(),
            windows: Vec::new(),
            credits: None,
            note: Some("Local runtime — no cloud subscription quota.".into()),
            fetched_at_ms: now_ms,
        }),
        Provider::Hermes | Provider::OpenCode | Provider::SubQ | Provider::MiMo => {
            Ok(ProviderQuota {
                provider,
                plan: None,
                status: "unsupported".into(),
                windows: Vec::new(),
                credits: None,
                note: Some("Context and turn token usage are tracked per conversation.".into()),
                fetched_at_ms: now_ms,
            })
        }
    };
    match result {
        Ok(quota) => {
            QUOTAS
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(provider, (Instant::now(), quota.clone()));
            quota
        }
        Err(msg) => ProviderQuota {
            provider,
            plan: None,
            status: "error".into(),
            windows: Vec::new(),
            credits: None,
            note: Some(msg),
            fetched_at_ms: now_ms,
        },
    }
}

#[cfg(test)]
mod quota_tests {
    use super::*;

    #[test]
    fn parses_codex_rate_limits_payload() {
        let payload = json!({
            "ordinaryUsageAllowed": true,
            "rateLimits": {
                "limitId": "codex",
                "limitName": null,
                "primary": {
                    "usedPercent": 5,
                    "windowDurationMins": 10080,
                    "resetsAt": 1797993427
                },
                "secondary": {
                    "usedPercent": 22,
                    "windowDurationMins": 300,
                    "resetsAt": 1797440000
                },
                "credits": {
                    "hasCredits": true,
                    "unlimited": false,
                    "balance": "$14.50"
                },
                "planType": "prolite",
                "spendControlReached": false,
                "rateLimitReachedType": null
            }
        });
        let (status, plan, credits, windows) = parse_codex_rate_limits(&payload);
        assert_eq!(status, "ok");
        assert_eq!(plan.as_deref(), Some("Pro Lite"));
        assert_eq!(credits.as_deref(), Some("Credits: $14.50"));
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].name, "Weekly");
        assert!((windows[0].utilization.unwrap() - 0.05).abs() < 1e-6);
        assert_eq!(windows[0].resets_at, Some(1797993427));
        assert_eq!(windows[1].name, "5h");
        assert!((windows[1].utilization.unwrap() - 0.22).abs() < 1e-6);
    }

    #[test]
    fn parses_agy_usage_json_payload() {
        let raw = r#"{"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.72,"reset_time":"2026-12-19T21:51:26Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.99,"reset_time":"2026-12-16T16:48:29Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1.0}]}]}}}"#;
        let quota = parse_agy_usage_json(raw).unwrap();
        assert_eq!(quota.status, "ok");
        assert_eq!(quota.windows.len(), 3);
        assert_eq!(quota.windows[0].group.as_deref(), Some("Gemini Models"));
        assert_eq!(quota.windows[0].name, "Weekly");
        assert!((quota.windows[0].utilization.unwrap() - 0.28).abs() < 1e-6);
        assert!(quota.windows[0].resets_at.is_some());
        assert_eq!(quota.windows[1].name, "5h");
        assert!((quota.windows[1].utilization.unwrap() - 0.01).abs() < 1e-6);
        assert_eq!(
            quota.windows[2].group.as_deref(),
            Some("Claude and GPT models")
        );
        assert!((quota.windows[2].utilization.unwrap() - 0.0).abs() < 1e-6);
    }

    #[test]
    fn parses_muse_empty_allowance_gracefully() {
        let raw = r#"{"schemaVersion":1,"allowance":null,"reason":"server_sent_no_usage","hint":"no usage yet"}"#;
        let quota = parse_muse_usage_json(raw).unwrap();
        assert_eq!(quota.status, "passive");
        assert!(quota.windows.is_empty());
        assert_eq!(quota.note.as_deref(), Some("no usage yet"));
    }
}
