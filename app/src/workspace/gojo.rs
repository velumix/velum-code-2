//! Full-width Gojo Roblox Studio Mission Control Dashboard (`ViewKind::Gojo`).
//!
//! Powered directly by Velum's native pure-Rust `GojoState` bridge (`backend/src/gojo.rs`):
//! - **Top Mission Bar**: live Roblox Studio session connection pill, bridge port,
//!   one-click Pull / Push / Dry-Run / Push+Create, Playtest Start & Stop,
//!   `VelumGojo.rbxmx` plugin install/repair, and live auto-poll toggle.
//! - **Left Pane — Live Studio Explorer**: browsable, searchable DataModel tree
//!   (`Workspace`, `ReplicatedStorage`, `ServerScriptService`, `StarterGui`, …)
//!   with class badges, script line counts, Scripts-Only filter, and 1-click
//!   "Ask Agent about Instance".
//! - **Center Pane — Live Output Console / Luau REPL / Bridge Doctor**:
//!   - Live color-coded `LogService` Output log stream (Errors / Warnings / Info)
//!     with 1-click "Send Errors to Agent".
//!   - Interactive Luau REPL to run live snippets directly in Roblox Studio.
//!   - Bridge Doctor diagnostics + detailed Pull/Push/Playtest output log.
//! - **Right Pane — Snapshots & Agent Context**: save/restore `.gojo/snapshots`
//!   backups and send full Studio context straight into Velum Code's Agent Dock.
use std::path::Path;

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Textarea, TextareaState},
    v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};
use serde_json::Value;

use crate::backend::{self, GojoDoctorReport};
use crate::toolchains::GojoAction;
use crate::{palette as c, Notification, ViewKind, Workspace, MONO};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GojoCenterTab {
    Output,
    LuauRepl,
    Doctor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GojoLogFilter {
    All,
    Errors,
    Warnings,
    Info,
}

impl GojoLogFilter {
    const ALL: [Self; 4] = [Self::All, Self::Errors, Self::Warnings, Self::Info];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Errors => "Errors",
            Self::Warnings => "Warnings",
            Self::Info => "Info",
        }
    }

    fn matches(self, kind: &str) -> bool {
        match self {
            Self::All => true,
            Self::Errors => kind.eq_ignore_ascii_case("MessageError"),
            Self::Warnings => kind.eq_ignore_ascii_case("MessageWarning"),
            Self::Info => kind.eq_ignore_ascii_case("MessageInfo"),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct GojoTreeRow {
    pub path: String,
    pub name: String,
    pub class_name: String,
    pub depth: usize,
    pub child_count: usize,
    pub lines: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct GojoOutputLine {
    pub kind: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(crate) struct GojoSnapshotEntry {
    pub id: String,
    pub files: usize,
}

pub(crate) struct GojoHubState {
    pub report: Option<GojoDoctorReport>,
    pub tree_rows: Vec<GojoTreeRow>,
    pub tree_total: usize,
    pub tree_truncated: bool,
    pub tree_scripts_only: bool,
    pub tree_loading: bool,
    pub tree_error: Option<String>,
    pub selected_node: Option<GojoTreeRow>,
    pub inspected_props: Vec<(String, String)>,
    pub inspected_attrs: Vec<(String, String)>,
    pub inspect_loading: bool,
    pub inspect_error: Option<String>,
    pub opening_script: bool,
    pub auto_push_on_save: bool,
    pub output_logs: Vec<GojoOutputLine>,
    pub output_filter: GojoLogFilter,
    pub output_loading: bool,
    pub center_tab: GojoCenterTab,
    pub live_poll: bool,
    pub repl_busy: bool,
    pub repl_output: Option<(String, bool)>,
    pub last_sync_output: Option<(String, bool)>,
    pub snapshots: Vec<GojoSnapshotEntry>,
    pub tree_filter_input: Entity<TextareaState>,
    pub luau_input: Entity<TextareaState>,
    pub snapshot_label_input: Entity<TextareaState>,
}

impl GojoHubState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let tree_filter_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Filter Studio Explorer (name or class)…")
        });
        let luau_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 12)
                .default_value(
                    "print('Hello from Velum Gojo —', game.Name, #workspace:GetChildren(), 'children')",
                )
                .placeholder("Write Luau to execute live inside connected Roblox Studio…")
        });
        let snapshot_label_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Snapshot label (optional)…")
        });
        Self {
            report: None,
            tree_rows: Vec::new(),
            tree_total: 0,
            tree_truncated: false,
            tree_scripts_only: false,
            tree_loading: false,
            tree_error: None,
            selected_node: None,
            inspected_props: Vec::new(),
            inspected_attrs: Vec::new(),
            inspect_loading: false,
            inspect_error: None,
            opening_script: false,
            auto_push_on_save: false,
            output_logs: Vec::new(),
            output_filter: GojoLogFilter::All,
            output_loading: false,
            center_tab: GojoCenterTab::Output,
            live_poll: true,
            repl_busy: false,
            repl_output: None,
            last_sync_output: None,
            snapshots: Vec::new(),
            tree_filter_input,
            luau_input,
            snapshot_label_input,
        }
    }
}

fn flatten_tree_nodes(
    nodes: &[Value],
    parent_path: &str,
    depth: usize,
    out: &mut Vec<GojoTreeRow>,
) {
    for node in nodes {
        let name = node["name"].as_str().unwrap_or("Instance").to_owned();
        let class_name = node["className"].as_str().unwrap_or("Instance").to_owned();
        let child_count = node["childCount"].as_u64().unwrap_or(0) as usize;
        let lines = node["lines"].as_u64();
        let path = if parent_path.is_empty() {
            format!("game.{name}")
        } else {
            format!("{parent_path}.{name}")
        };
        out.push(GojoTreeRow {
            path: path.clone(),
            name,
            class_name,
            depth,
            child_count,
            lines,
        });
        if let Some(children) = node["children"].as_array() {
            flatten_tree_nodes(children, &path, depth + 1, out);
        }
    }
}

fn parse_tree_payload(val: &Value) -> (Vec<GojoTreeRow>, usize, bool) {
    let mut rows = Vec::new();
    if let Some(nodes) = val["nodes"].as_array() {
        flatten_tree_nodes(nodes, "", 0, &mut rows);
    }
    let total = val["totalNodes"].as_u64().unwrap_or(rows.len() as u64) as usize;
    let truncated = val["truncated"].as_bool().unwrap_or(false);
    (rows, total, truncated)
}

fn parse_output_payload(val: &Value) -> Vec<GojoOutputLine> {
    val["logs"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|entry| GojoOutputLine {
                    kind: entry["type"].as_str().unwrap_or("MessageOutput").to_owned(),
                    message: entry["message"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn scan_gojo_snapshots(workspace: &Path) -> Vec<GojoSnapshotEntry> {
    let dir = workspace.join(".gojo").join("snapshots");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut list: Vec<GojoSnapshotEntry> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let id = e.file_name().to_str()?.to_owned();
            let files = count_files_recursive(&e.path().join("src"));
            Some(GojoSnapshotEntry { id, files })
        })
        .collect();
    list.sort_by(|a, b| b.id.cmp(&a.id));
    list
}

fn count_files_recursive(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            count += count_files_recursive(&p);
        } else if p.is_file() {
            count += 1;
        }
    }
    count
}

fn log_kind_color(kind: &str) -> Hsla {
    match kind {
        "MessageError" => c::red(),
        "MessageWarning" => c::yellow(),
        "MessageInfo" => c::accent(),
        _ => c::text_muted(),
    }
}

fn log_kind_tag(kind: &str) -> &'static str {
    match kind {
        "MessageError" => "ERR",
        "MessageWarning" => "WARN",
        "MessageInfo" => "INFO",
        _ => "OUT",
    }
}

fn is_script_class(class_name: &str) -> bool {
    matches!(class_name, "Script" | "LocalScript" | "ModuleScript")
}

impl Workspace {
    pub(crate) fn gojo_badge(&self) -> Option<String> {
        let count = self
            .gojo_hub
            .report
            .as_ref()
            .map(|r| r.studios.len())
            .unwrap_or(0);
        if count > 0 {
            Some(count.to_string())
        } else {
            None
        }
    }

    pub(crate) fn open_gojo_view(&mut self, cx: &mut Context<Self>) {
        self.refresh_gojo_hub(true, cx);
    }

    pub(crate) fn refresh_gojo_hub(&mut self, include_tree: bool, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let ws = self.workspace_path();
        let ws_path = std::path::PathBuf::from(&ws);
        self.gojo_hub.snapshots = scan_gojo_snapshots(&ws_path);

        let app_doc = app.clone();
        let ws_doc = ws.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let report = backend::gojo_doctor(&app_doc, &ws_doc);
            let output = if !report.studios.is_empty() {
                backend::gojo_read_output(&app_doc, 160).ok()
            } else {
                None
            };
            let _ = tx.send((report, output));
        });

        cx.spawn(async move |this, cx| {
            let Ok((report, output)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let connected = !report.studios.is_empty();
                this.gojo_installed = report.plugin_installed;
                this.gojo_hub.report = Some(report);
                if let Some(val) = output {
                    this.gojo_hub.output_logs = parse_output_payload(&val);
                }
                if include_tree && connected && !this.gojo_hub.tree_loading {
                    this.refresh_gojo_tree(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn refresh_gojo_tree(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        self.gojo_hub.tree_loading = true;
        self.gojo_hub.tree_error = None;
        cx.notify();

        let scripts_only = self.gojo_hub.tree_scripts_only;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_inspect_tree_opts(&app, scripts_only));
        });

        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.gojo_hub.tree_loading = false;
                match res {
                    Ok(val) => {
                        let (rows, total, truncated) = parse_tree_payload(&val);
                        this.gojo_hub.tree_rows = rows;
                        this.gojo_hub.tree_total = total;
                        this.gojo_hub.tree_truncated = truncated;
                        this.gojo_hub.tree_error = None;
                    }
                    Err(err) => {
                        this.gojo_hub.tree_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn refresh_gojo_output(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        self.gojo_hub.output_loading = true;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_read_output(&app, 200));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.gojo_hub.output_loading = false;
                match res {
                    Ok(val) => {
                        this.gojo_hub.output_logs = parse_output_payload(&val);
                    }
                    Err(err) => {
                        this.gojo_hub.last_sync_output = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_gojo_luau(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let code = self.gojo_hub.luau_input.read(cx).value().trim().to_owned();
        if code.is_empty() {
            return;
        }
        self.gojo_hub.repl_busy = true;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_execute_luau(&app, &code));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.gojo_hub.repl_busy = false;
                match res {
                    Ok(val) => {
                        let pretty =
                            val["output"]
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| {
                                    serde_json::to_string_pretty(&val).unwrap_or_default()
                                });
                        this.gojo_hub.repl_output = Some((pretty, false));
                        this.refresh_gojo_output(cx);
                    }
                    Err(err) => {
                        this.gojo_hub.repl_output = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_gojo_playtest(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        self.gojo_busy = true;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_playtest(&app, action));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.gojo_busy = false;
                match res {
                    Ok(val) => {
                        let msg = val["message"]
                            .as_str()
                            .unwrap_or("Playtest command sent.")
                            .to_owned();
                        this.gojo_hub.last_sync_output = Some((msg.clone(), false));
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                    }
                    Err(err) => {
                        this.gojo_hub.last_sync_output = Some((err.clone(), true));
                        this.notifications.push(Notification {
                            tab: None,
                            text: err,
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn install_gojo_plugin_action(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_install_plugin());
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(path) => {
                        this.gojo_installed = true;
                        let msg = format!(
                            "Installed VelumGojo.rbxmx at {path}. Restart Roblox Studio to connect."
                        );
                        this.gojo_hub.last_sync_output = Some((msg.clone(), false));
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                        this.refresh_gojo_hub(false, cx);
                    }
                    Err(err) => {
                        this.gojo_hub.last_sync_output = Some((err.clone(), true));
                        this.notifications.push(Notification {
                            tab: None,
                            text: err,
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn save_gojo_snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let ws = self.workspace_path();
        let label = self
            .gojo_hub
            .snapshot_label_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        self.gojo_hub
            .snapshot_label_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_snapshot(&app, &ws, &label));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let ws_path = std::path::PathBuf::from(this.workspace_path());
                this.gojo_hub.snapshots = scan_gojo_snapshots(&ws_path);
                match res {
                    Ok(val) => {
                        let msg = val["message"]
                            .as_str()
                            .unwrap_or("Saved Gojo snapshot.")
                            .to_owned();
                        this.gojo_hub.last_sync_output = Some((msg.clone(), false));
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                    }
                    Err(err) => {
                        this.gojo_hub.last_sync_output = Some((err.clone(), true));
                        this.notifications.push(Notification {
                            tab: None,
                            text: err,
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn restore_gojo_snapshot(&mut self, snapshot_id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let ws = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_restore(&app, &ws, &snapshot_id));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(val) => {
                        let msg = val["message"]
                            .as_str()
                            .unwrap_or("Restored Gojo snapshot.")
                            .to_owned();
                        this.gojo_hub.last_sync_output = Some((msg.clone(), false));
                        this.explorer.update(cx, |e, cx| e.refresh(cx));
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                    }
                    Err(err) => {
                        this.gojo_hub.last_sync_output = Some((err.clone(), true));
                        this.notifications.push(Notification {
                            tab: None,
                            text: err,
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn inspect_selected_gojo_node(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        self.gojo_hub.inspect_loading = true;
        self.gojo_hub.inspect_error = None;
        self.gojo_hub.inspected_props.clear();
        self.gojo_hub.inspected_attrs.clear();
        cx.notify();
        let path_req = path.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_inspect_instance(&app, &path_req));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let still_same = this
                    .gojo_hub
                    .selected_node
                    .as_ref()
                    .is_some_and(|n| n.path == path);
                if !still_same {
                    return;
                }
                this.gojo_hub.inspect_loading = false;
                match res {
                    Ok(val) => {
                        this.gojo_hub.inspected_props = val["properties"]
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|p| {
                                        let k = p["name"].as_str()?;
                                        let v = p["value"].as_str()?;
                                        Some((k.to_owned(), v.to_owned()))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        this.gojo_hub.inspected_attrs = val["attributes"]
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|p| {
                                        let k = p["name"].as_str()?;
                                        let v = p["value"].as_str()?;
                                        Some((k.to_owned(), v.to_owned()))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                    }
                    Err(err) => {
                        this.gojo_hub.inspect_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_gojo_script_in_editor(
        &mut self,
        studio_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let ws = self.workspace_path();
        self.gojo_hub.opening_script = true;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_pull_single_script(&app, &ws, &studio_path));
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.gojo_hub.opening_script = false;
                match res {
                    Ok(val) => {
                        if let Some(fp) = val["file_path"].as_str() {
                            let file_path = std::path::PathBuf::from(fp);
                            this.view = ViewKind::Editor;
                            this.explorer.update(cx, |e, cx| e.refresh(cx));
                            this.active_editor().update(cx, |e, cx| {
                                e.open_file(file_path, None, None, window, cx);
                            });
                            let msg = val["message"]
                                .as_str()
                                .unwrap_or("Opened live Roblox script in Editor.")
                                .to_owned();
                            this.gojo_hub.last_sync_output = Some((msg.clone(), false));
                            this.notifications.push(Notification {
                                tab: None,
                                text: msg,
                                error: false,
                            });
                        }
                    }
                    Err(err) => {
                        this.gojo_hub.last_sync_output = Some((err.clone(), true));
                        this.notifications.push(Notification {
                            tab: None,
                            text: err,
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn auto_push_saved_luau_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !self.gojo_hub.auto_push_on_save {
            return;
        }
        let is_luau = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("luau") || ext.eq_ignore_ascii_case("lua"));
        if !is_luau {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let ws = self.workspace_path();
        let file_str = path.to_string_lossy().into_owned();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::gojo_push_single_file(&app, &ws, &file_str, false));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(val) => {
                        if val["skipped"].as_bool() == Some(true) {
                            return;
                        }
                        let msg = val["message"]
                            .as_str()
                            .unwrap_or("Auto-pushed Luau script to Roblox Studio.")
                            .to_owned();
                        let status = val["status"].as_str().unwrap_or("");
                        let is_err = matches!(status, "missing" | "class_mismatch");
                        this.gojo_hub.last_sync_output = Some((msg.clone(), is_err));
                        if status != "unchanged" {
                            this.notifications.push(Notification {
                                tab: None,
                                text: msg,
                                error: is_err,
                            });
                        }
                    }
                    Err(err) => {
                        this.gojo_hub.last_sync_output = Some((err.clone(), true));
                        this.notifications.push(Notification {
                            tab: None,
                            text: format!("Gojo Auto-Push failed: {err}"),
                            error: true,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn dispatch_gojo_prompt_to_agent(
        &mut self,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view != ViewKind::Chat {
            self.agent_dock_open = true;
        }
        self.composer.update(cx, |s, cx| {
            s.set_value(prompt, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn gojo_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let report = self.gojo_hub.report.clone();
        let connected_studio = report.as_ref().and_then(|r| r.studios.first()).cloned();
        let bridge_port = report.as_ref().and_then(|r| r.bridge_port);
        let plugin_ok = report
            .as_ref()
            .map(|r| r.plugin_installed)
            .unwrap_or(self.gojo_installed);
        let local_scripts = report.as_ref().map(|r| r.local_script_count).unwrap_or(0);
        let busy = self.gojo_busy;
        let active_tab = self.gojo_hub.center_tab;
        let output_filter = self.gojo_hub.output_filter;

        let (conn_label, conn_color) = match (&connected_studio, bridge_port) {
            (Some(st), Some(port)) => (
                format!(
                    "Connected: {} (:{port})",
                    if st.name.is_empty() {
                        "Roblox Studio"
                    } else {
                        &st.name
                    }
                ),
                c::green(),
            ),
            (Some(st), None) => (
                format!(
                    "Connected: {}",
                    if st.name.is_empty() {
                        "Roblox Studio"
                    } else {
                        &st.name
                    }
                ),
                c::green(),
            ),
            (None, Some(port)) => (
                format!("Bridge Listening :{port} · Waiting for Studio"),
                c::yellow(),
            ),
            (None, None) => ("Bridge Starting…".into(), c::text_muted()),
        };

        let header = h_flex()
            .h(px(40.))
            .flex_none()
            .px_3()
            .gap_2()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .text_xs()
            .child(Icon::new(IconName::Frame).xsmall().text_color(c::accent()))
            .child(
                div()
                    .font_semibold()
                    .text_color(c::text())
                    .child("Gojo Studio"),
            )
            .child(
                h_flex()
                    .gap_1()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(c::element())
                    .child(div().size(px(6.)).rounded_full().bg(conn_color))
                    .child(div().text_color(conn_color).child(conn_label)),
            )
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(c::element())
                    .text_color(c::text_muted())
                    .child(format!("{local_scripts} local script(s)")),
            )
            .child(div().flex_1())
            .child(
                Button::new("gojo-hub-pull")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowDown)
                    .label("Pull")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run_gojo_action(GojoAction::Pull, cx);
                    })),
            )
            .child(
                Button::new("gojo-hub-push")
                    .primary()
                    .xsmall()
                    .icon(IconName::ArrowUp)
                    .label("Push")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run_gojo_action(GojoAction::Push, cx);
                    })),
            )
            .child(
                Button::new("gojo-hub-dry")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Eye)
                    .label("Dry-Run")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run_gojo_action(GojoAction::PushDryRun, cx);
                    })),
            )
            .child(
                Button::new("gojo-hub-play")
                    .ghost()
                    .xsmall()
                    .label("Playtest")
                    .disabled(busy || connected_studio.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run_gojo_playtest("start", cx);
                    })),
            )
            .child(
                Button::new("gojo-hub-stop-play")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Square)
                    .tooltip("Stop Roblox Studio playtest")
                    .disabled(busy || connected_studio.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.run_gojo_playtest("stop", cx);
                    })),
            )
            .child(
                Button::new("gojo-hub-plugin")
                    .xsmall()
                    .when(!plugin_ok, |b| b.primary())
                    .when(plugin_ok, |b| b.ghost())
                    .label(if plugin_ok {
                        "Plugin OK"
                    } else {
                        "Install Plugin"
                    })
                    .tooltip("Install or update VelumGojo.rbxmx in Roblox Studio Plugins")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.install_gojo_plugin_action(cx);
                    })),
            )
            .child(
                Button::new("gojo-hub-autopush")
                    .xsmall()
                    .when(self.gojo_hub.auto_push_on_save, |b| b.primary())
                    .when(!self.gojo_hub.auto_push_on_save, |b| b.ghost())
                    .label(if self.gojo_hub.auto_push_on_save {
                        "Auto-Push: ON"
                    } else {
                        "Auto-Push: OFF"
                    })
                    .tooltip(
                        "Rojo-style live sync: automatically push saved .luau files to Roblox Studio",
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.gojo_hub.auto_push_on_save = !this.gojo_hub.auto_push_on_save;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("gojo-hub-poll")
                    .ghost()
                    .xsmall()
                    .label(if self.gojo_hub.live_poll {
                        "Live: ON"
                    } else {
                        "Live: OFF"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.gojo_hub.live_poll = !this.gojo_hub.live_poll;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("gojo-hub-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .tooltip("Refresh Studio Explorer, Output logs & Doctor")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_gojo_hub(true, cx);
                    })),
            );

        // Left Pane: Live Roblox Studio Explorer Tree
        let tree_query = self
            .gojo_hub
            .tree_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let filtered_rows: Vec<GojoTreeRow> = self
            .gojo_hub
            .tree_rows
            .iter()
            .filter(|r| {
                tree_query.is_empty()
                    || r.name.to_ascii_lowercase().contains(&tree_query)
                    || r.class_name.to_ascii_lowercase().contains(&tree_query)
                    || r.path.to_ascii_lowercase().contains(&tree_query)
            })
            .cloned()
            .collect();
        let selected_path = self.gojo_hub.selected_node.as_ref().map(|n| n.path.clone());

        let left_pane = v_flex()
            .w(px(290.))
            .h_full()
            .flex_none()
            .border_r_1()
            .border_color(c::border())
            .bg(c::surface())
            .child(
                h_flex()
                    .px_2p5()
                    .py_2()
                    .gap_1p5()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_semibold()
                            .text_color(c::text())
                            .child(if self.gojo_hub.tree_truncated {
                                format!("Studio Explorer ({}+)", self.gojo_hub.tree_total)
                            } else {
                                format!("Studio Explorer ({})", self.gojo_hub.tree_total)
                            }),
                    )
                    .child(
                        Button::new("gojo-tree-scripts-only")
                            .xsmall()
                            .when(self.gojo_hub.tree_scripts_only, |b| b.primary())
                            .when(!self.gojo_hub.tree_scripts_only, |b| b.ghost())
                            .label("Scripts")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.gojo_hub.tree_scripts_only = !this.gojo_hub.tree_scripts_only;
                                this.refresh_gojo_tree(cx);
                            })),
                    )
                    .child(
                        Button::new("gojo-tree-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .disabled(self.gojo_hub.tree_loading)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_gojo_tree(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .p_2()
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::border())
                            .child(
                                Textarea::new(&self.gojo_hub.tree_filter_input)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .id("gojo-explorer-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5()
                    .when(self.gojo_hub.tree_loading, |d| {
                        d.child(
                            div()
                                .p_2()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("Inspecting Roblox Studio DataModel…"),
                        )
                    })
                    .when_some(self.gojo_hub.tree_error.clone(), |d, err| {
                        d.child(div().p_2().text_xs().text_color(c::yellow()).child(err))
                    })
                    .when(
                        !self.gojo_hub.tree_loading
                            && self.gojo_hub.tree_error.is_none()
                            && filtered_rows.is_empty(),
                        |d| {
                            d.child(
                                div()
                                    .p_2()
                                    .text_xs()
                                    .text_color(c::text_muted())
                                    .child(if connected_studio.is_some() {
                                        "No matching instances."
                                    } else {
                                        "Open Roblox Studio with Velum Gojo plugin active to browse the live DataModel."
                                    }),
                            )
                        },
                    )
                    .children(filtered_rows.into_iter().enumerate().map(|(ix, row)| {
                        let is_sel = selected_path.as_deref() == Some(row.path.as_str());
                        let indent = (row.depth.min(8) as f32) * 12.;
                        let is_script = is_script_class(&row.class_name);
                        let row_clone = row.clone();
                        h_flex()
                            .id(("gojo-node", ix))
                            .pl(px(6. + indent))
                            .pr_2()
                            .py_1()
                            .gap_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .text_xs()
                            .when(is_sel, |d| d.bg(c::element_selected()))
                            .when(!is_sel, |d| d.hover(|s| s.bg(c::element_hover())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let p = row_clone.path.clone();
                                this.gojo_hub.selected_node = Some(row_clone.clone());
                                this.inspect_selected_gojo_node(p, cx);
                            }))
                            .child(
                                Icon::new(if is_script {
                                    IconName::FileText
                                } else {
                                    IconName::Folder
                                })
                                .xsmall()
                                .text_color(if is_script {
                                    c::accent()
                                } else {
                                    c::text_muted()
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_color(c::text())
                                    .child(row.name.clone()),
                            )
                            .child(
                                div()
                                    .text_color(c::text_placeholder())
                                    .child(match row.lines {
                                        Some(l) => format!("{l}L"),
                                        None => row.class_name.clone(),
                                    }),
                            )
                    })),
            )
            .when_some(self.gojo_hub.selected_node.clone(), |d, node| {
                let path = node.path.clone();
                let path_edit = path.clone();
                let path_ref = path.clone();
                let cls = node.class_name.clone();
                let kids = node.child_count;
                let is_script = is_script_class(&cls);
                let props = self.gojo_hub.inspected_props.clone();
                let attrs = self.gojo_hub.inspected_attrs.clone();
                let inspect_loading = self.gojo_hub.inspect_loading;
                let inspect_err = self.gojo_hub.inspect_error.clone();
                let opening_script = self.gojo_hub.opening_script;
                d.child(
                    v_flex()
                        .p_2()
                        .gap_1p5()
                        .border_t_1()
                        .border_color(c::border())
                        .bg(c::bg())
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_xs()
                                        .font_family(MONO)
                                        .truncate()
                                        .text_color(c::accent())
                                        .child(path.clone()),
                                )
                                .child(
                                    Button::new("gojo-inspect-refresh")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::RefreshCw)
                                        .disabled(inspect_loading)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.inspect_selected_gojo_node(path_ref.clone(), cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child(format!("{cls} · {kids} child(ren)")),
                        )
                        .child(
                            v_flex()
                                .id("gojo-props-scroll")
                                .max_h(px(140.))
                                .overflow_y_scroll()
                                .p_1p5()
                                .gap_0p5()
                                .rounded_md()
                                .bg(c::surface())
                                .border_1()
                                .border_color(c::border())
                                .text_xs()
                                .when(inspect_loading, |b| {
                                    b.child(
                                        div()
                                            .text_color(c::text_muted())
                                            .child("Reading live Studio properties…"),
                                    )
                                })
                                .when_some(inspect_err, |b, err| {
                                    b.child(div().text_color(c::yellow()).child(err))
                                })
                                .children(props.into_iter().map(|(k, v)| {
                                    h_flex()
                                        .gap_1p5()
                                        .font_family(MONO)
                                        .child(div().text_color(c::text_muted()).child(k))
                                        .child(
                                            div()
                                                .flex_1()
                                                .truncate()
                                                .text_color(c::text())
                                                .child(v),
                                        )
                                }))
                                .children(attrs.into_iter().map(|(k, v)| {
                                    h_flex()
                                        .gap_1p5()
                                        .font_family(MONO)
                                        .child(
                                            div()
                                                .text_color(c::accent())
                                                .child(format!("@{k}")),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .truncate()
                                                .text_color(c::text())
                                                .child(v),
                                        )
                                })),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .when(is_script, |row| {
                                    row.child(
                                        Button::new("gojo-open-script-editor")
                                            .primary()
                                            .xsmall()
                                            .icon(IconName::FileText)
                                            .label(if opening_script {
                                                "Opening…"
                                            } else {
                                                "Open in Editor"
                                            })
                                            .disabled(opening_script)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_gojo_script_in_editor(
                                                    path_edit.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("gojo-ask-agent-node")
                                        .xsmall()
                                        .when(!is_script, |b| b.primary())
                                        .when(is_script, |b| b.ghost())
                                        .icon(IconName::Bot)
                                        .label("Ask Agent")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let prompt = format!(
                                                "Inspect Roblox Studio instance `{path}` ({cls}) using Gojo tools and explain or improve it."
                                            );
                                            this.dispatch_gojo_prompt_to_agent(prompt, window, cx);
                                        })),
                                ),
                        ),
                )
            });

        // Center Pane: Output Console / Luau REPL / Bridge Doctor
        let err_count = self
            .gojo_hub
            .output_logs
            .iter()
            .filter(|l| l.kind.eq_ignore_ascii_case("MessageError"))
            .count();

        let center_tabs = h_flex()
            .px_3()
            .py_2()
            .gap_1p5()
            .border_b_1()
            .border_color(c::border())
            .bg(c::surface())
            .child(
                Button::new("gojo-tab-output")
                    .xsmall()
                    .when(active_tab == GojoCenterTab::Output, |b| b.primary())
                    .when(active_tab != GojoCenterTab::Output, |b| b.ghost())
                    .label(format!("Output ({})", self.gojo_hub.output_logs.len()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.gojo_hub.center_tab = GojoCenterTab::Output;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("gojo-tab-repl")
                    .xsmall()
                    .when(active_tab == GojoCenterTab::LuauRepl, |b| b.primary())
                    .when(active_tab != GojoCenterTab::LuauRepl, |b| b.ghost())
                    .label("Luau REPL")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.gojo_hub.center_tab = GojoCenterTab::LuauRepl;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("gojo-tab-doctor")
                    .xsmall()
                    .when(active_tab == GojoCenterTab::Doctor, |b| b.primary())
                    .when(active_tab != GojoCenterTab::Doctor, |b| b.ghost())
                    .label("Doctor & Sync")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.gojo_hub.center_tab = GojoCenterTab::Doctor;
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .when(active_tab == GojoCenterTab::Output && err_count > 0, |d| {
                let err_lines: Vec<String> = self
                    .gojo_hub
                    .output_logs
                    .iter()
                    .filter(|l| l.kind.eq_ignore_ascii_case("MessageError"))
                    .rev()
                    .take(15)
                    .map(|l| l.message.clone())
                    .collect();
                d.child(
                    Button::new("gojo-send-errors-agent")
                        .primary()
                        .xsmall()
                        .icon(IconName::Bot)
                        .label(format!("Fix {err_count} Error(s) in Agent"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let joined = err_lines.join("\n");
                            let prompt = format!(
                                "Fix these Roblox Studio Output errors captured by Gojo:\n```\n{joined}\n```"
                            );
                            this.dispatch_gojo_prompt_to_agent(prompt, window, cx);
                        })),
                )
            });

        let center_body: AnyElement = match active_tab {
            GojoCenterTab::Output => {
                let logs: Vec<GojoOutputLine> = self
                    .gojo_hub
                    .output_logs
                    .iter()
                    .filter(|l| output_filter.matches(&l.kind))
                    .cloned()
                    .collect();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        h_flex()
                            .px_3()
                            .py_1p5()
                            .gap_1()
                            .border_b_1()
                            .border_color(c::border())
                            .children(GojoLogFilter::ALL.into_iter().map(|flt| {
                                Button::new(("gojo-log-flt", flt as usize))
                                    .xsmall()
                                    .when(output_filter == flt, |b| b.primary())
                                    .when(output_filter != flt, |b| b.ghost())
                                    .label(flt.label())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.gojo_hub.output_filter = flt;
                                        cx.notify();
                                    }))
                            }))
                            .child(div().flex_1())
                            .child(
                                Button::new("gojo-output-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .disabled(self.gojo_hub.output_loading)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_gojo_output(cx);
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("gojo-output-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_3()
                            .gap_1()
                            .font_family(MONO)
                            .text_xs()
                            .when(logs.is_empty(), |d| {
                                d.child(div().text_color(c::text_muted()).child(
                                    if connected_studio.is_some() {
                                        "No Output messages captured in this filter yet."
                                    } else {
                                        "Connect Roblox Studio (with VelumGojo.rbxmx plugin enabled) to stream live Output logs here."
                                    },
                                ))
                            })
                            .children(logs.into_iter().map(|line| {
                                let col = log_kind_color(&line.kind);
                                h_flex()
                                    .gap_2()
                                    .items_start()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(c::surface())
                                    .child(
                                        div()
                                            .w(px(36.))
                                            .flex_none()
                                            .font_semibold()
                                            .text_color(col)
                                            .child(log_kind_tag(&line.kind)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_color(c::text())
                                            .child(line.message),
                                    )
                            })),
                    )
                    .into_any_element()
            }
            GojoCenterTab::LuauRepl => {
                let repl_out = self.gojo_hub.repl_output.clone();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .p_3()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("Execute Live Luau in Connected Roblox Studio"),
                            )
                            .child(
                                Button::new("gojo-snip-ws")
                                    .ghost()
                                    .xsmall()
                                    .label("List Workspace")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.gojo_hub.luau_input.update(cx, |s, cx| {
                                            s.set_value(
                                                "for _, c in ipairs(workspace:GetChildren()) do print(c.ClassName, c.Name) end",
                                                window,
                                                cx,
                                            );
                                        });
                                    })),
                            )
                            .child(
                                Button::new("gojo-snip-mem")
                                    .ghost()
                                    .xsmall()
                                    .label("Stats")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.gojo_hub.luau_input.update(cx, |s, cx| {
                                            s.set_value(
                                                "local Stats = game:GetService('Stats'); print('TotalMemMB:', Stats:GetTotalMemoryUsageMb())",
                                                window,
                                                cx,
                                            );
                                        });
                                    })),
                            )
                            .child(
                                Button::new("gojo-run-luau")
                                    .primary()
                                    .small()
                                    .label(if self.gojo_hub.repl_busy {
                                        "Running…"
                                    } else {
                                        "Run Luau"
                                    })
                                    .disabled(
                                        self.gojo_hub.repl_busy || connected_studio.is_none(),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_gojo_luau(cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(c::editor_dark())
                            .border_1()
                            .border_color(c::border_strong())
                            .font_family(MONO)
                            .child(
                                Textarea::new(&self.gojo_hub.luau_input)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                    )
                    .when_some(repl_out, |d, (text, is_err)| {
                        d.child(
                            v_flex()
                                .id("gojo-repl-out")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_2p5()
                                .rounded_md()
                                .bg(c::surface())
                                .border_1()
                                .border_color(if is_err { c::red() } else { c::border() })
                                .font_family(MONO)
                                .text_xs()
                                .text_color(if is_err { c::red() } else { c::green() })
                                .child(text),
                        )
                    })
                    .into_any_element()
            }
            GojoCenterTab::Doctor => {
                let checks = report
                    .as_ref()
                    .map(|r| r.checks.clone())
                    .unwrap_or_default();
                let sync_out = self
                    .gojo_hub
                    .last_sync_output
                    .clone()
                    .or_else(|| self.gojo_notice.clone());
                v_flex()
                    .id("gojo-doctor-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .gap_2()
                    .children(checks.into_iter().map(|chk| {
                        let ok = chk.status == "ok";
                        let warn = chk.status == "warn";
                        h_flex()
                            .gap_2()
                            .p_2()
                            .rounded_md()
                            .bg(c::surface())
                            .border_1()
                            .border_color(c::border())
                            .child(
                                Icon::new(if ok {
                                    IconName::CircleCheck
                                } else {
                                    IconName::TriangleAlert
                                })
                                .xsmall()
                                .text_color(if ok {
                                    c::green()
                                } else if warn {
                                    c::yellow()
                                } else {
                                    c::red()
                                }),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child(chk.name),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c::text_muted())
                                            .child(chk.detail),
                                    ),
                            )
                    }))
                    .when_some(sync_out, |d, (msg, is_err)| {
                        d.child(
                            v_flex()
                                .p_2p5()
                                .rounded_md()
                                .bg(c::editor_dark())
                                .border_1()
                                .border_color(if is_err { c::red() } else { c::border() })
                                .font_family(MONO)
                                .text_xs()
                                .text_color(if is_err { c::red() } else { c::text() })
                                .child(msg),
                        )
                    })
                    .into_any_element()
            }
        };

        let center_pane = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(c::bg())
            .child(center_tabs)
            .child(center_body);

        // Right Pane: Snapshots & Agent Actions
        let snapshots = self.gojo_hub.snapshots.clone();
        let studio_name_ctx = connected_studio
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Offline".into());
        let right_pane = v_flex()
            .w(px(260.))
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(c::border())
            .bg(c::surface())
            .p_2p5()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(c::text())
                    .child("Snapshots & Recovery"),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .px_1p5()
                            .py_0p5()
                            .rounded_md()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::border())
                            .child(
                                Textarea::new(&self.gojo_hub.snapshot_label_input)
                                    .appearance(false)
                                    .bordered(false),
                            ),
                    )
                    .child(
                        Button::new("gojo-save-snap")
                            .primary()
                            .xsmall()
                            .label("Save")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_gojo_snapshot(window, cx);
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("gojo-snaps-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_1()
                    .when(snapshots.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c::text_muted())
                                .child("No .gojo/snapshots saved yet."),
                        )
                    })
                    .children(snapshots.into_iter().enumerate().map(|(ix, snap)| {
                        let snap_id = snap.id.clone();
                        h_flex()
                            .id(("gojo-snap", ix))
                            .p_1p5()
                            .gap_1p5()
                            .rounded_md()
                            .bg(c::bg())
                            .border_1()
                            .border_color(c::border())
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(c::text())
                                            .child(snap.id),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(c::text_muted())
                                            .child(format!("{} script(s)", snap.files)),
                                    ),
                            )
                            .child(
                                Button::new(("gojo-restore", ix))
                                    .ghost()
                                    .xsmall()
                                    .label("Restore")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.restore_gojo_snapshot(snap_id.clone(), cx);
                                    })),
                            )
                    })),
            )
            .child(
                v_flex()
                    .pt_2()
                    .gap_1p5()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        Button::new("gojo-push-create-btn")
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .label("Push + Create Missing")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_gojo_action(GojoAction::PushCreate, cx);
                            })),
                    )
                    .child(
                        Button::new("gojo-send-ctx-agent")
                            .primary()
                            .small()
                            .icon(IconName::Bot)
                            .label("Send Studio Context to Agent")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let prompt = format!(
                                    "Inspect the connected Roblox Studio place ('{studio_name_ctx}', {local_scripts} local scripts) using Gojo MCP tools (`gojo_inspect_tree`, `gojo_read_output`) and summarize any issues or improvements."
                                );
                                this.dispatch_gojo_prompt_to_agent(prompt, window, cx);
                            })),
                    ),
            );

        v_flex()
            .size_full()
            .bg(c::bg())
            .child(header)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(left_pane)
                    .child(center_pane)
                    .child(right_pane),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{parse_output_payload, parse_tree_payload, GojoLogFilter};

    #[test]
    fn flattens_studio_tree_nodes_with_paths_and_depth() {
        let payload = json!({
            "totalNodes": 2,
            "truncated": false,
            "nodes": [{
                "name": "ServerScriptService",
                "className": "ServerScriptService",
                "childCount": 1,
                "children": [{
                    "name": "Main",
                    "className": "Script",
                    "childCount": 0,
                    "lines": 42,
                    "children": []
                }]
            }]
        });
        let (rows, total, truncated) = parse_tree_payload(&payload);
        assert_eq!(total, 2);
        assert!(!truncated);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path, "game.ServerScriptService");
        assert_eq!(rows[1].path, "game.ServerScriptService.Main");
        assert_eq!(rows[1].depth, 1);
        assert_eq!(rows[1].lines, Some(42));
    }

    #[test]
    fn parses_and_filters_studio_output_logs() {
        let payload = json!({
            "logs": [
                { "type": "MessageOutput", "message": "boot ok" },
                { "type": "MessageError", "message": "nil index" }
            ]
        });
        let logs = parse_output_payload(&payload);
        assert_eq!(logs.len(), 2);
        assert!(GojoLogFilter::Errors.matches(&logs[1].kind));
        assert!(!GojoLogFilter::Errors.matches(&logs[0].kind));
    }
}
