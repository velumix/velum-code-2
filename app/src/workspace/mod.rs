//! Workspace submodules splitting preferences, extensions, editor operations,
//! navigation, agent runtime, window chrome, and shared UI micro-components.
mod agent;
mod agent_ui;
mod auth;
mod automation;
mod beads;
mod bots;
mod chrome;
mod colab;
mod editor_ops;
mod extensions;
mod forge;
mod github;
mod gojo;
mod navigation;
mod preferences;
mod remote;
mod team;
mod tools;
mod updates;

pub(crate) use auth::{ActiveOAuthFlow, OAuthTarget};
pub(crate) use beads::{BeadsHubState, ChatBeadsTab};
pub(crate) use bots::BotStudioState;
pub(crate) use colab::{open_external_url, ExtInputBoxState, ExtMessageState, ExtQuickPickState};
pub(crate) use github::{GitHubHubTab, GitHubStateFilter};
pub(crate) use gojo::GojoHubState;
pub(crate) use team::TeamFilter;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    LazyLock, Mutex,
};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::backend::{AgentEvent, Catalog, Provider};
use crate::hud::{HudChamfer as _, HudMaterial};
use crate::palette as c;
use crate::sample::{self, Entry, ToolState};
use crate::ui::UiStyled as _;
use crate::Workspace;

pub(crate) fn icon_button(id: &'static str, icon: IconName, tip: &'static str) -> Button {
    Button::new(id).ghost().xsmall().icon(icon).tooltip(tip)
}

/// A button inside an approval or question card; the primary one is filled.
pub(crate) fn request_button(id: (&'static str, usize), label: String, primary: bool) -> Button {
    let button = Button::new(id).small().label(label);
    if primary {
        button.primary()
    } else {
        button
    }
}

/// A muted line inside the model menu.
pub(crate) fn menu_note(text: String) -> AnyElement {
    div()
        .px_2()
        .py_2()
        .text_meta()
        .text_color(c::text_muted())
        .child(text)
        .into_any_element()
}

/// "now", "5m", "3h", "2d" from a unix timestamp in seconds.
pub(crate) fn relative_time(modified: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(modified);
    age_label(now.saturating_sub(modified))
}

pub(crate) fn age_label(age: u64) -> String {
    match age {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", age / 60),
        3600..=86399 => format!("{}h", age / 3600),
        _ => format!("{}d", age / 86400),
    }
}

/// Folds a saved conversation's events into transcript rows.
pub(crate) fn restored_entries(events: &[AgentEvent]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut tools: std::collections::HashMap<String, usize> = Default::default();
    for event in events {
        match event {
            AgentEvent::TurnStart { prompt, .. } => {
                entries.push(Entry::User(prompt.clone().into()))
            }
            AgentEvent::UserMessage { text } => entries.push(Entry::User(text.clone().into())),
            AgentEvent::SteerInjected { text } => entries.push(Entry::Steer(text.clone().into())),
            AgentEvent::Artifact { card } => entries.push(Entry::Artifact(Box::new(card.clone()))),
            AgentEvent::AssistantDelta { text } => match entries.last_mut() {
                Some(Entry::Assistant(previous)) => {
                    *previous = format!("{previous}{text}").into();
                }
                _ => entries.push(Entry::Assistant(text.clone().into())),
            },
            AgentEvent::Reasoning { text, .. } => match entries.last_mut() {
                Some(Entry::Thinking { body, .. }) => {
                    if !text.is_empty() {
                        *body = format!("{body}{text}").into();
                    }
                }
                _ => entries.push(Entry::Thinking {
                    label: "Thought".into(),
                    body: text.clone().into(),
                    duration_ms: None,
                }),
            },
            AgentEvent::ToolStart {
                task_id,
                name,
                detail,
            } => {
                let title = match detail {
                    Some(detail) if !detail.is_empty() => format!("{name}  {detail}"),
                    _ => name.clone(),
                };
                tools.insert(task_id.clone(), entries.len());
                entries.push(Entry::Tool {
                    icon: sample::tool_icon(name),
                    title: title.into(),
                    input: SharedString::default(),
                    detail: SharedString::default(),
                    state: ToolState::Running,
                    elapsed_ms: None,
                });
            }
            AgentEvent::ToolInput {
                task_id,
                detail,
                input,
                ..
            } => {
                if let Some(&row) = tools.get(task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        mut title,
                        detail: out,
                        state,
                        elapsed_ms,
                        ..
                    }) = entries.get(row).cloned()
                    {
                        if let Some(d) = detail {
                            if !d.is_empty() && !title.contains("  ") {
                                title = format!("{title}  {d}").into();
                            }
                        }
                        let formatted = serde_json::to_string_pretty(input).unwrap_or_default();
                        entries[row] = Entry::Tool {
                            icon,
                            title,
                            input: formatted.into(),
                            detail: out,
                            state,
                            elapsed_ms,
                        };
                    }
                }
            }
            AgentEvent::ToolDelta { task_id, text } => {
                if let Some(&row) = tools.get(task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        input,
                        detail,
                        state,
                        elapsed_ms,
                    }) = entries.get(row).cloned()
                    {
                        let mut joined = String::with_capacity(detail.len() + text.len());
                        joined.push_str(&detail);
                        joined.push_str(text);
                        entries[row] = Entry::Tool {
                            icon,
                            title,
                            input,
                            detail: cap_tool_output(&joined).into(),
                            state,
                            elapsed_ms,
                        };
                    }
                }
            }
            AgentEvent::ToolResult {
                task_id: Some(task_id),
                text,
                ..
            } => {
                if let Some(&row) = tools.get(task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        input,
                        state,
                        elapsed_ms,
                        ..
                    }) = entries.get(row).cloned()
                    {
                        entries[row] = Entry::Tool {
                            icon,
                            title,
                            input,
                            detail: cap_tool_output(text).into(),
                            state,
                            elapsed_ms,
                        };
                    }
                }
            }
            AgentEvent::ToolEnd {
                task_id, status, ..
            } => {
                if let Some(row) = tools.remove(task_id) {
                    if let Some(Entry::Tool {
                        icon,
                        title,
                        input,
                        detail,
                        elapsed_ms,
                        ..
                    }) = entries.get(row).cloned()
                    {
                        let state = if matches!(status.as_str(), "failed" | "blocked" | "cancelled")
                        {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        };
                        entries[row] = Entry::Tool {
                            icon,
                            title,
                            input,
                            detail,
                            state,
                            elapsed_ms,
                        };
                    }
                }
            }
            AgentEvent::Notice { text } => entries.push(Entry::Notice {
                text: text.clone().into(),
                error: false,
            }),
            _ => {}
        }
    }
    entries
}

pub(crate) fn chip(id: &'static str, icon: IconName, label: String, color: Hsla) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_1()
        .px_2()
        .row_compact()
        .chamfer_badge()
        .border_1()
        .border_color(gpui::transparent_black())
        .hover(move |s| {
            s.border_color(color.opacity(0.6)).bg(HudMaterial::badge(
                c::element_hover(),
                color,
                0.55,
            ))
        })
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(label)
}

pub(crate) fn chip_button(id: &'static str, label: String) -> Stateful<Div> {
    let accent = c::accent();
    h_flex()
        .id(id)
        .gap_0p5()
        .px_2()
        .row_compact()
        .chamfer_badge()
        .border_1()
        .border_color(gpui::transparent_black())
        .font_medium()
        .hover(move |s| {
            s.border_color(accent.opacity(0.45)).bg(HudMaterial::badge(
                c::element_hover(),
                accent,
                0.35,
            ))
        })
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .child(label)
        .child(
            Icon::new(IconName::ChevronDown)
                .xsmall()
                .text_color(c::text_muted()),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Info,
    Success,
    Error,
}

/// A short-lived message in the bottom-right corner.
#[derive(Clone)]
pub(crate) struct Toast {
    pub id: u64,
    pub text: SharedString,
    pub kind: ToastKind,
}

/// How long a toast stays up; errors stay longer so they can be read.
const TOAST_TTL: std::time::Duration = std::time::Duration::from_millis(3200);
const TOAST_TTL_ERROR: std::time::Duration = std::time::Duration::from_millis(6500);
/// At most this many toasts at once; older ones give way.
const TOAST_MAX: usize = 3;

impl Workspace {
    /// Shows a toast and removes it again after a few seconds.
    pub(crate) fn toast(
        &mut self,
        text: impl Into<SharedString>,
        kind: ToastKind,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast {
            id,
            text: text.into(),
            kind,
        });
        if self.toasts.len() > TOAST_MAX {
            self.toasts.remove(0);
        }
        let ttl = if kind == ToastKind::Error {
            TOAST_TTL_ERROR
        } else {
            TOAST_TTL
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ttl).await;
            let _ = this.update(cx, |this, cx| {
                this.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// True while something app-wide is in flight: the agent backend
    /// starting, a registry search or catalog fetch, an extension install or
    /// command.
    pub(crate) fn background_busy(&self) -> bool {
        matches!(self.backend, crate::Backend::Starting)
            || self.ext_progress.is_some()
            || self.extensions_loading
            || !self.catalog_loading.is_empty()
            || !self.extensions_installing.is_empty()
    }

    pub(crate) fn toast_layer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .right_3()
            .bottom_3()
            .flex()
            .flex_col()
            .items_end()
            .gap_2()
            .children(self.toasts.iter().map(|toast| {
                let id = toast.id;
                let (icon, color) = match toast.kind {
                    ToastKind::Info => (IconName::Info, c::info()),
                    ToastKind::Success => (IconName::CircleCheck, c::success()),
                    ToastKind::Error => (IconName::CircleX, c::error()),
                };
                crate::motion::toast_slide(
                    ("toast-in", id),
                    h_flex()
                        .id(("toast", id))
                        .relative()
                        .overflow_hidden()
                        .max_w(px(380.))
                        .gap_2()
                        .pl(px(14.))
                        .pr_3()
                        .py_2()
                        .chamfer_tile()
                        .border_1()
                        .border_color(color.opacity(0.65))
                        .bg(HudMaterial::tile(c::elevated(), color, 0.38, 0.0))
                        .shadow_lg()
                        .text_label()
                        .text_color(c::text())
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toasts.retain(|t| t.id != id);
                            cx.notify();
                        }))
                        .child(Icon::new(icon).small().text_color(color))
                        .child(div().flex_1().min_w_0().child(toast.text.clone())),
                )
            }))
    }
}

/// Width of the activity bar (the far-left icon column).
pub(crate) const ACTIVITY_BAR_WIDTH: Pixels = px(44.);

/// One activity-bar icon: an accent line on the left when active, a count
/// badge when there is one, and a tooltip naming it.
pub(crate) fn activity_item(
    id: &'static str,
    icon: IconName,
    tip: &'static str,
    active: bool,
    badge: Option<String>,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .w_full()
        .h(px(40.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(if active {
            c::activity_bar_fg()
        } else {
            c::activity_bar_inactive_fg()
        })
        .hover(|s| s.text_color(c::activity_bar_fg()))
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip).build(window, cx))
        .when(active, |d| {
            d.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(9.))
                    .bottom(px(9.))
                    .w(px(2.5))
                    .rounded_full()
                    .bg(c::tab_indicator()),
            )
        })
        .child(
            div()
                .size(px(30.))
                .rounded(px(9.))
                .border_1()
                .border_color(if active {
                    c::tab_indicator().opacity(0.42)
                } else {
                    gpui::transparent_black()
                })
                .flex()
                .items_center()
                .justify_center()
                .when(active, |d| {
                    d.bg(HudMaterial::badge(
                        c::element_selected(),
                        c::tab_indicator(),
                        0.45,
                    ))
                })
                .when(!active, |d| {
                    let accent = c::accent();
                    d.hover(move |s| {
                        s.border_color(accent.opacity(0.35)).bg(HudMaterial::badge(
                            c::element_hover(),
                            accent,
                            0.25,
                        ))
                    })
                })
                .child(Icon::new(icon).size(px(18.))),
        )
        .when_some(badge.filter(|b| b != "0"), |d, b| {
            d.child(
                div()
                    .absolute()
                    .top(px(4.))
                    .right(px(5.))
                    .min_w(px(15.))
                    .h(px(15.))
                    .px_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .chamfer_badge()
                    .bg(c::badge())
                    .text_color(c::badge_fg())
                    .text_caption()
                    .font_semibold()
                    .child(b),
            )
        })
}

pub(crate) fn dot(color: Hsla) -> Div {
    div().size(px(7.)).rounded_full().bg(color).flex_none()
}

/// A status dot that breathes while its work is live. Synced so every live
/// dot pulses together, and capped at 30 fps: with demand-driven vsync this
/// is what keeps the window waking, so it shouldn't wake it more than needed.
pub(crate) fn pulse_dot(id: impl Into<ElementId>, color: Hsla) -> AnimationElement<Div> {
    dot(color).with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(1400))
            .repeat_synced()
            .with_easing(pulsating_between(0.3, 1.))
            .with_max_fps(30.),
        |dot, opacity| dot.opacity(opacity),
    )
}

/// A spinning loader for in-flight work (gpui-component's `Spinner` can't
/// cap its frame rate).
pub(crate) fn spinner(id: impl Into<ElementId>, color: Hsla) -> AnimationElement<Icon> {
    Icon::new(IconName::LoaderCircle)
        .xsmall()
        .text_color(color)
        .with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(900))
                .repeat_synced()
                .with_max_fps(60.),
            |icon, delta| icon.transform(Transformation::rotate(percentage(delta))),
        )
}

const CATALOG_CACHE_TTL_SECS: u64 = 6 * 3600;
static CATALOG_SAVE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static CATALOG_SAVE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Serialize, Deserialize)]
struct CachedCatalogEntry {
    catalog: Catalog,
    saved_at_unix: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct CatalogCacheFile {
    version: u32,
    entries: HashMap<Provider, CachedCatalogEntry>,
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn catalog_cache_path() -> PathBuf {
    #[cfg(windows)]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local)
            .join("Velum Code GPUI")
            .join("catalog-cache.json");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("velum-code-gpui")
            .join("catalog-cache.json");
    }
    std::env::temp_dir().join("velum-code-gpui-catalog-cache.json")
}

/// Loads cached provider catalogs for instant 0ms startup rendering and reports
/// which entries have exceeded `CATALOG_CACHE_TTL_SECS` (or came from the legacy
/// un-timestamped format) so `ensure_catalog` refreshes them in the background.
pub(crate) fn load_catalog_cache() -> (HashMap<Provider, Catalog>, HashSet<Provider>) {
    load_catalog_cache_from(&catalog_cache_path(), unix_now_secs())
}

pub(crate) fn load_catalog_cache_from(
    path: &std::path::Path,
    now_unix: u64,
) -> (HashMap<Provider, Catalog>, HashSet<Provider>) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return (HashMap::new(), HashSet::new());
    };
    if let Ok(file) = serde_json::from_str::<CatalogCacheFile>(&raw) {
        if file.version >= 1 {
            let mut catalogs = HashMap::with_capacity(file.entries.len());
            let mut stale = HashSet::new();
            for (provider, entry) in file.entries {
                if now_unix.saturating_sub(entry.saved_at_unix) >= CATALOG_CACHE_TTL_SECS {
                    stale.insert(provider);
                }
                catalogs.insert(provider, entry.catalog);
            }
            return (catalogs, stale);
        }
    }
    // Legacy flat map fallback: keep for immediate display but mark stale for refresh.
    if let Ok(legacy) = serde_json::from_str::<HashMap<Provider, Catalog>>(&raw) {
        let stale: HashSet<Provider> = legacy.keys().copied().collect();
        return (legacy, stale);
    }
    (HashMap::new(), HashSet::new())
}

/// Atomically merges a single provider's refreshed catalog into `catalog-cache.json`
/// under a process-wide mutex with a unique temp file per write, preventing
/// concurrent warmup threads from interleaving or clobbering newer updates.
pub(crate) fn save_catalog_entry(provider: Provider, catalog: Catalog) {
    save_catalog_entry_at(&catalog_cache_path(), provider, catalog, unix_now_secs());
}

pub(crate) fn save_catalog_entry_at(
    path: &std::path::Path,
    provider: Provider,
    catalog: Catalog,
    now_unix: u64,
) {
    let _guard = CATALOG_SAVE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut cache = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| {
            serde_json::from_str::<CatalogCacheFile>(&raw)
                .ok()
                .filter(|f| f.version >= 1)
                .or_else(|| {
                    // Preserve any other providers from a legacy flat-map cache
                    // as stale (`saved_at_unix = 0`) rather than dropping them.
                    serde_json::from_str::<HashMap<Provider, Catalog>>(&raw)
                        .ok()
                        .map(|legacy| CatalogCacheFile {
                            version: 1,
                            entries: legacy
                                .into_iter()
                                .map(|(p, c)| {
                                    (
                                        p,
                                        CachedCatalogEntry {
                                            catalog: c,
                                            saved_at_unix: 0,
                                        },
                                    )
                                })
                                .collect(),
                        })
                })
        })
        .unwrap_or_else(|| CatalogCacheFile {
            version: 1,
            entries: HashMap::new(),
        });
    cache.entries.insert(
        provider,
        CachedCatalogEntry {
            catalog,
            saved_at_unix: now_unix,
        },
    );
    if let Ok(payload) = serde_json::to_string(&cache) {
        let seq = CATALOG_SAVE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
        if std::fs::write(&tmp, payload).is_ok() {
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

pub(crate) fn reasoning_label(effort: &str) -> SharedString {
    match effort {
        "none" => "Off".into(),
        "minimal" => "Minimal".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "xhigh" => "Extra High".into(),
        "max" => "Max".into(),
        "ultra" => "Ultra".into(),
        "" => "Default".into(),
        other => other.to_owned().into(),
    }
}

pub(crate) fn reasoning_description(effort: &str) -> &'static str {
    match effort {
        "none" => "Direct responses with extended thinking disabled.",
        "minimal" => "Very light reasoning for quick lookups.",
        "low" => "Fast responses with light step-by-step thinking.",
        "medium" => "Balanced speed and reasoning depth for everyday coding.",
        "high" => "Deep multi-step reasoning for complex refactors and debugging.",
        "xhigh" => "Extended reasoning budget for tough architecture & edge cases.",
        "max" | "ultra" => "Maximum reasoning depth before answering.",
        _ => "Provider-defined reasoning effort level.",
    }
}

pub(crate) fn cap_tool_output(text: &str) -> String {
    const MAX_CHARS: usize = 12_000;
    let total = text.chars().count();
    if total <= MAX_CHARS {
        return text.to_owned();
    }
    let skip = total - MAX_CHARS;
    let byte_start = text.char_indices().nth(skip).map_or(0, |(idx, _)| idx);
    format!("…[earlier output truncated]\n{}", &text[byte_start..])
}

pub(crate) fn format_tokens(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

pub(crate) fn record_recent_workspace(list: &mut Vec<String>, path: &str) {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return;
    }
    list.retain(|existing| !existing.eq_ignore_ascii_case(trimmed));
    list.insert(0, trimmed.to_owned());
    if list.len() > 12 {
        list.truncate(12);
    }
}

/// Whether two workspace strings name the same folder. Paths arrive in
/// different shapes - canonicalized by the backend, `\\?\`-prefixed, or as
/// picked - so compare canonical forms when both exist and a normalized
/// spelling otherwise.
pub(crate) fn same_workspace(a: &str, b: &str) -> bool {
    fn normalized(path: &str) -> String {
        let mut text = path.trim().replace('/', "\\");
        if let Some(rest) = text.strip_prefix("\\\\?\\") {
            text = rest.to_owned();
        }
        while text.len() > 3 && text.ends_with('\\') {
            text.pop();
        }
        text
    }
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let canonical = |p: &str| {
        std::fs::canonicalize(p)
            .map(|c| normalized(&c.display().to_string()))
            .ok()
    };
    match (canonical(a), canonical(b)) {
        (Some(ca), Some(cb)) => ca.eq_ignore_ascii_case(&cb),
        _ => normalized(a).eq_ignore_ascii_case(&normalized(b)),
    }
}

#[cfg(test)]
mod tests {
    use super::same_workspace;

    #[test]
    fn workspace_spellings_compare_equal() {
        assert!(same_workspace("C:\\Work\\Repo", "c:/work/repo/"));
        assert!(same_workspace("\\\\?\\C:\\Work\\Repo", "C:\\Work\\Repo"));
        assert!(!same_workspace("C:\\Work\\Repo", "C:\\Work\\Other"));
        assert!(!same_workspace("", "C:\\Work\\Repo"));
    }
}
