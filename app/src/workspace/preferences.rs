//! Shell startup restore, preferences persistence, disk auto-reload,
//! Gojo sync actions, and color/icon theme switching.
use std::path::PathBuf;
use std::rc::Rc;

use gpui::*;
use gpui_component::{Theme, ThemeConfig};

use crate::backend::{self, Provider};
use crate::extensions;
use crate::palette;
use crate::toolchains;
use crate::workspace::record_recent_workspace;
use crate::{Backend, Notification, SidebarMode, Workspace};

impl Workspace {
    pub(crate) fn backend_ready(&mut self, app: backend::AppHandle, cx: &mut Context<Self>) {
        self.load_history(app.clone(), cx);
        self.velum_plugins = backend::plugins_list(&app);
        // Restore this shell's saved settings before the first thread picks
        // up the default provider and approval mode.
        if let Ok(Some(profile)) = backend::preferences(&app) {
            self.apply_shell_preferences(&profile);
        }
        self.apply_theme_to_cx(cx);
        let font_size = self.editor_font_size;
        let tab_size = self.tab_size;
        let auto_save = self.auto_save;
        let soft_wrap = self.soft_wrap;
        self.editor.update(cx, |e, cx| {
            e.set_font_size(font_size, cx);
            e.set_tab_size(tab_size);
            e.set_auto_save(auto_save);
            e.set_initial_soft_wrap(soft_wrap);
        });
        self.editor_split.update(cx, |e, cx| {
            e.set_font_size(font_size, cx);
            e.set_tab_size(tab_size);
            e.set_auto_save(auto_save);
            e.set_initial_soft_wrap(soft_wrap);
        });
        let editor_wrap = self.editor.clone();
        let split_wrap = self.editor_split.clone();
        let _ = self.window_handle.update(cx, |_, window, cx| {
            editor_wrap.update(cx, |e, cx| e.set_soft_wrap(soft_wrap, window, cx));
            split_wrap.update(cx, |e, cx| e.set_soft_wrap(soft_wrap, window, cx));
        });
        self.notebook
            .update(cx, |n, cx| n.set_font_size(font_size, cx));
        if let Some(dock) = &self.terminal {
            dock.update(cx, |d, cx| d.set_font_size(font_size, cx));
        }
        self.activate_runtime_extensions(cx);
        self.backend = Backend::Ready { app, sessions: 0 };
        self.new_thread(cx);
        self.sync_workspace_views(cx);
        self.restore_saved_session_tabs(cx);
        let tab_count = self.saved_primary_tabs.len() + self.saved_split_tabs.len();
        let backend_detail = if tab_count > 0 {
            format!("{} · {tab_count} tabs", self.theme.label())
        } else {
            format!("{} · Ready", self.theme.label())
        };
        self.bootstrap
            .complete_stage(crate::bootstrap::BootStage::Backend, backend_detail);
        // Sidebar badges come from the real board and bot list.
        self.load_board(cx);
        self.load_bots(cx);
        self.load_automations(cx);
        self.load_velum_skills(cx);
        self.sync_remote_snapshot(cx);
        self.refresh_provider_auth(cx);
        if self.auto_check_updates {
            self.check_for_updates(false, cx);
        }
    }

    /// Applies `settings.gpui` from the shared preferences profile.
    pub(crate) fn apply_shell_preferences(&mut self, profile: &serde_json::Value) {
        let Some(gpui) = profile.get("settings").and_then(|s| s.get("gpui")) else {
            return;
        };
        if let Some(provider) = gpui
            .get("provider")
            .cloned()
            .and_then(|v| serde_json::from_value::<Provider>(v).ok())
        {
            self.provider = provider;
        }
        if let Some(model) = gpui.get("model").and_then(serde_json::Value::as_str) {
            self.options.model = model.to_owned();
        }
        if let Some(reasoning) = gpui.get("reasoning").and_then(serde_json::Value::as_str) {
            self.options.reasoning = reasoning.to_owned();
        }
        if let Some(yolo) = gpui.get("yolo").and_then(serde_json::Value::as_bool) {
            self.yolo = yolo;
        }
        if let Some(open) = gpui
            .get("sidebar_open")
            .and_then(serde_json::Value::as_bool)
        {
            self.sidebar_open = open;
        }
        if let Some(open) = gpui
            .get("agent_dock_open")
            .and_then(serde_json::Value::as_bool)
        {
            self.agent_dock_open = open;
        }
        if let Some(mode) = gpui.get("sidebar_mode").and_then(serde_json::Value::as_str) {
            self.sidebar_mode = match mode {
                "threads" => SidebarMode::Threads,
                "search" => SidebarMode::Search,
                _ => SidebarMode::Files,
            };
        }
        if let Some(ws) = gpui.get("workspace").and_then(serde_json::Value::as_str) {
            if !ws.is_empty() && std::path::Path::new(ws).is_dir() {
                self.workspace_override = Some(ws.to_owned());
            }
        }
        if let Some(split) = gpui
            .get("editor_split_open")
            .and_then(serde_json::Value::as_bool)
        {
            self.editor_split_open = split;
        }
        if let Some(fmt) = gpui
            .get("format_on_save")
            .and_then(serde_json::Value::as_bool)
        {
            self.format_on_save = fmt;
        }
        if let Some(wrap) = gpui.get("soft_wrap").and_then(serde_json::Value::as_bool) {
            self.soft_wrap = wrap;
        }
        if let Some(ts) = gpui.get("tab_size").and_then(serde_json::Value::as_u64) {
            self.tab_size = (ts as u32).clamp(2, 8);
        }
        if let Some(auto) = gpui.get("auto_save").and_then(serde_json::Value::as_bool) {
            self.auto_save = auto;
        }
        if let Some(size) = gpui
            .get("editor_font_size")
            .and_then(serde_json::Value::as_f64)
        {
            self.editor_font_size = (size as f32).clamp(9., 28.);
        }
        if let Some(w) = gpui
            .get("sidebar_width")
            .and_then(serde_json::Value::as_f64)
        {
            self.sidebar_width = (w as f32).clamp(180., 480.);
        }
        if let Some(w) = gpui.get("agent_width").and_then(serde_json::Value::as_f64) {
            self.agent_width = (w as f32).clamp(280., 780.);
        }
        if let Some(h) = gpui
            .get("terminal_height")
            .and_then(serde_json::Value::as_f64)
        {
            self.terminal_height = (h as f32).clamp(140., 760.);
        }
        if let Some(theme_id) = gpui.get("theme").and_then(serde_json::Value::as_str) {
            self.theme = palette::AppTheme::from_id(theme_id);
        }
        self.custom_theme_id = gpui
            .get("custom_theme")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        self.icon_theme_id = gpui
            .get("icon_theme")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if self.icon_theme_id.is_none() {
            // Auto-pick an installed icon theme if the user already installed one.
            self.icon_theme_id = self
                .installed_extensions
                .iter()
                .filter(|ext| ext.enabled)
                .flat_map(|ext| ext.icon_themes.iter())
                .next()
                .map(|t| t.id.clone());
        }
        if let Some(cfg) = gpui
            .get("colab_guardrails")
            .cloned()
            .and_then(|v| serde_json::from_value::<crate::colab_mcp::ColabGuardrailsConfig>(v).ok())
        {
            self.colab_mcp.set_config(cfg);
        }
        if let Some(auto) = gpui
            .get("auto_check_updates")
            .and_then(serde_json::Value::as_bool)
        {
            self.auto_check_updates = auto;
        }
        if let Some(tabs) = gpui.get("open_tabs").and_then(serde_json::Value::as_array) {
            self.saved_primary_tabs = tabs
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if let Some(tabs) = gpui.get("split_tabs").and_then(serde_json::Value::as_array) {
            self.saved_split_tabs = tabs
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        if let Some(drafts) = gpui
            .get("thread_drafts")
            .and_then(serde_json::Value::as_object)
        {
            self.saved_drafts = drafts
                .iter()
                .filter_map(|(k, v)| {
                    let text = v.as_str()?;
                    if text.trim().is_empty() || text.len() > 16_384 {
                        return None;
                    }
                    Some((k.clone(), text.to_owned()))
                })
                .take(24)
                .collect();
        }
        if let Some(recent) = gpui
            .get("recent_workspaces")
            .and_then(serde_json::Value::as_array)
        {
            let mut loaded = Vec::new();
            for item in recent.iter().filter_map(serde_json::Value::as_str) {
                if std::path::Path::new(item).is_dir() {
                    record_recent_workspace(&mut loaded, item);
                }
            }
            // Reverse so MRU order from JSON is preserved.
            let ordered: Vec<String> = recent
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|p| std::path::Path::new(p).is_dir())
                .map(str::to_owned)
                .take(12)
                .collect();
            if !ordered.is_empty() {
                self.recent_workspaces = ordered;
            } else if !loaded.is_empty() {
                self.recent_workspaces = loaded;
            }
        }
    }

    /// Persists this shell's settings without blocking the UI thread.
    pub(crate) fn save_shell_preferences(&self) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let gpui = serde_json::json!({
            "provider": self.provider,
            "model": self.options.model,
            "reasoning": self.options.reasoning,
            "yolo": self.yolo,
            "sidebar_open": self.sidebar_open,
            "agent_dock_open": self.agent_dock_open,
            "editor_split_open": self.editor_split_open,
            "format_on_save": self.format_on_save,
            "soft_wrap": self.soft_wrap,
            "tab_size": self.tab_size,
            "auto_save": self.auto_save,
            "editor_font_size": self.editor_font_size,
            "sidebar_width": self.sidebar_width,
            "agent_width": self.agent_width,
            "terminal_height": self.terminal_height,
            "theme": self.theme.id(),
            "custom_theme": self.custom_theme_id,
            "icon_theme": self.icon_theme_id,
            "auto_check_updates": self.auto_check_updates,
            "colab_guardrails": self.colab_mcp.config(),
            "open_tabs": self.saved_primary_tabs,
            "split_tabs": self.saved_split_tabs,
            "thread_drafts": self.saved_drafts,
            "recent_workspaces": self.recent_workspaces,
            "sidebar_mode": match self.sidebar_mode {
                SidebarMode::Files => "files",
                SidebarMode::Search => "search",
                SidebarMode::Threads => "threads",
            },
            "workspace": self.workspace_override,
        });
        let _ = self.prefs_tx.send((app, gpui));
    }

    pub(crate) fn sync_session_tabs_and_save(&mut self, cx: &App) {
        let primary: Vec<String> = self
            .editor
            .read(cx)
            .open_tab_paths()
            .into_iter()
            .take(16)
            .map(|p| p.display().to_string())
            .collect();
        let split: Vec<String> = self
            .editor_split
            .read(cx)
            .open_tab_paths()
            .into_iter()
            .take(16)
            .map(|p| p.display().to_string())
            .collect();
        if primary != self.saved_primary_tabs || split != self.saved_split_tabs {
            self.saved_primary_tabs = primary;
            self.saved_split_tabs = split;
            self.save_shell_preferences();
        }
    }

    pub(crate) fn restore_saved_session_tabs(&mut self, cx: &mut Context<Self>) {
        let primary_paths: Vec<PathBuf> = self
            .saved_primary_tabs
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect();
        let split_paths: Vec<PathBuf> = self
            .saved_split_tabs
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect();
        if primary_paths.is_empty() && split_paths.is_empty() {
            return;
        }
        let editor = self.editor.clone();
        let editor_split = self.editor_split.clone();
        let _ = self.window_handle.update(cx, |_, window, cx| {
            for path in primary_paths {
                editor.update(cx, |e, cx| e.open_file(path, None, None, window, cx));
            }
            for path in split_paths {
                editor_split.update(cx, |e, cx| e.open_file(path, None, None, window, cx));
            }
        });
    }

    /// Reloads any unmodified open tabs that changed on disk and refreshes
    /// Explorer, Quick Open index, and Git Diff (e.g. after an AI agent turn
    /// or Gojo pull modifies workspace files).
    pub(crate) fn sync_disk_changes(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.explorer.update(cx, |e, cx| e.refresh(cx));
        self.diff_panel.update(cx, |d, cx| d.refresh(cx));
        self.refresh_file_index(cx);
        self.load_branch(cx);
        let editor = self.editor.clone();
        let editor_split = self.editor_split.clone();
        if let Some(window) = window {
            editor.update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
            editor_split.update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
        } else {
            let _ = self.window_handle.update(cx, |_, window, cx| {
                editor.update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
                editor_split.update(cx, |e, cx| e.reload_changed_from_disk(window, cx));
            });
        }
    }

    pub(crate) fn has_gojo_support(&self) -> bool {
        self.has_gojo_place_file
            || (self.gojo_installed
                && self
                    .toolchains
                    .iter()
                    .any(|t| t.spec.key == "luau" && t.detected_in_workspace))
    }

    pub(crate) fn run_gojo_action(
        &mut self,
        action: toolchains::GojoAction,
        cx: &mut Context<Self>,
    ) {
        if self.gojo_busy {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        if matches!(
            action,
            toolchains::GojoAction::Push
                | toolchains::GojoAction::PushDryRun
                | toolchains::GojoAction::PushCreate
        ) {
            self.save_all_files(cx);
        }
        self.gojo_busy = true;
        self.gojo_notice = None;
        cx.notify();

        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = match action {
                toolchains::GojoAction::Pull => backend::gojo_pull(&app, &workspace),
                toolchains::GojoAction::Push => backend::gojo_push(&app, &workspace, false, false),
                toolchains::GojoAction::PushDryRun => {
                    backend::gojo_push(&app, &workspace, true, false)
                }
                toolchains::GojoAction::PushCreate => {
                    backend::gojo_push(&app, &workspace, false, true)
                }
            }
            .map(|v| {
                v["message"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            });
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.gojo_busy = false;
                match result {
                    Ok(msg) => {
                        this.gojo_notice = Some((msg.clone(), false));
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                        if action == toolchains::GojoAction::Pull {
                            this.sync_disk_changes(None, cx);
                        }
                    }
                    Err(err) => {
                        this.gojo_notice = Some((err.clone(), true));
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

    pub(crate) fn run_gojo_extra(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        if self.gojo_busy {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.gojo_busy = true;
        self.gojo_notice = None;
        cx.notify();
        let workspace = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res: Result<String, String> = match kind {
                "doctor" => {
                    let rep = backend::gojo_doctor(&app, &workspace);
                    let summary = rep
                        .checks
                        .iter()
                        .map(|c| format!("[{}] {}: {}", c.status.to_uppercase(), c.name, c.detail))
                        .collect::<Vec<_>>()
                        .join("\n");
                    Ok(summary)
                }
                "output" => backend::gojo_read_output(&app, 12).map(|v| {
                    let logs = v["logs"].as_array().cloned().unwrap_or_default();
                    if logs.is_empty() {
                        "No Studio output captured yet.".to_owned()
                    } else {
                        logs.iter()
                            .map(|l| {
                                format!(
                                    "[{}] {}",
                                    l["type"].as_str().unwrap_or("MessageOutput"),
                                    l["message"].as_str().unwrap_or("")
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    }
                }),
                "playtest_start" => backend::gojo_playtest(&app, "start").map(|v| {
                    v["message"]
                        .as_str()
                        .unwrap_or("Playtest starting.")
                        .to_owned()
                }),
                "playtest_stop" => backend::gojo_playtest(&app, "stop").map(|v| {
                    v["message"]
                        .as_str()
                        .unwrap_or("Playtest stopping.")
                        .to_owned()
                }),
                "snapshot" => backend::gojo_snapshot(&app, &workspace, "manual").map(|v| {
                    v["message"]
                        .as_str()
                        .unwrap_or("Snapshot saved.")
                        .to_owned()
                }),
                "tree" => backend::gojo_inspect_tree(&app).map(|v| {
                    let total = v["totalNodes"].as_u64().unwrap_or(0);
                    let name = v["studioName"].as_str().unwrap_or("Studio");
                    format!("Inspected '{name}': {total} DataModel nodes scanned.")
                }),
                _ => Err("Unknown Gojo command.".into()),
            };
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.gojo_busy = false;
                match result {
                    Ok(msg) => this.gojo_notice = Some((msg, false)),
                    Err(err) => this.gojo_notice = Some((err, true)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn refresh_forge_status(&mut self, cx: &mut Context<Self>) {
        let ws = self.workspace_path();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::forge_doctor(&ws));
        });
        cx.spawn(async move |this, cx| {
            let Ok(rep) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.forge_report = Some(rep);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_forge_op(
        &mut self,
        label: &'static str,
        work: Box<dyn FnOnce() -> Result<String, String> + Send>,
        cx: &mut Context<Self>,
    ) {
        if self.forge_busy {
            return;
        }
        self.forge_busy = true;
        self.forge_notice = Some((format!("Running {label}…"), false));
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.forge_busy = false;
                match result {
                    Ok(msg) => {
                        this.forge_notice = Some((msg.clone(), false));
                        this.toast(msg, crate::workspace::ToastKind::Success, cx);
                        this.refresh_forge_status(cx);
                        this.load_velum_skills(cx);
                    }
                    Err(err) => {
                        this.forge_notice = Some((err.clone(), true));
                        this.toast(err, crate::workspace::ToastKind::Error, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn set_theme(&mut self, theme: palette::AppTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.custom_theme_id = None;
        self.apply_theme_to_cx(cx);
        if let Some(dock) = &self.terminal {
            dock.update(cx, |d, cx| d.notify_theme_changed(cx));
        }
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn set_custom_theme(&mut self, theme_id: String, cx: &mut Context<Self>) {
        if extensions::find_installed_theme(&self.installed_extensions, &theme_id).is_none() {
            return;
        }
        self.custom_theme_id = Some(theme_id);
        self.apply_theme_to_cx(cx);
        if let Some(dock) = &self.terminal {
            dock.update(cx, |d, cx| d.notify_theme_changed(cx));
        }
        self.save_shell_preferences();
        cx.notify();
    }

    pub(crate) fn set_icon_theme(&mut self, icon_theme_id: Option<String>, cx: &mut Context<Self>) {
        match &icon_theme_id {
            Some(id) => {
                let Some(spec) =
                    extensions::find_installed_icon_theme(&self.installed_extensions, id)
                else {
                    return;
                };
                match extensions::set_active_icon_theme(Some(spec)) {
                    Ok(count) => {
                        self.icon_theme_id = Some(id.clone());
                        self.extensions_notice = Some((
                            format!(
                                "Activated icon theme {} ({count} icon mappings).",
                                spec.name
                            ),
                            false,
                        ));
                    }
                    Err(err) => {
                        self.extensions_notice = Some((err, true));
                        cx.notify();
                        return;
                    }
                }
            }
            None => {
                let _ = extensions::set_active_icon_theme(None);
                self.icon_theme_id = None;
                self.extensions_notice =
                    Some(("Switched back to default built-in icons.".into(), false));
            }
        }
        self.save_shell_preferences();
        self.explorer.update(cx, |_, cx| cx.notify());
        self.editor.update(cx, |_, cx| cx.notify());
        self.editor_split.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(crate) fn apply_icon_theme(&self) {
        if let Some(id) = &self.icon_theme_id {
            if let Some(spec) =
                extensions::find_installed_icon_theme(&self.installed_extensions, id)
            {
                let _ = extensions::set_active_icon_theme(Some(spec));
                return;
            }
        }
        let _ = extensions::set_active_icon_theme(None);
    }

    pub(crate) fn apply_theme_to_cx(&self, cx: &mut Context<Self>) {
        self.apply_icon_theme();
        if let Some(custom_id) = &self.custom_theme_id {
            if let Some(custom) =
                extensions::find_installed_theme(&self.installed_extensions, custom_id)
            {
                if let Ok(config) = serde_json::from_str::<ThemeConfig>(&custom.theme_config_json) {
                    palette::set_custom_colors(Some((custom.colors(), custom.name.clone())));
                    Theme::change(custom.mode(), None, cx);
                    Theme::global_mut(cx).apply_config(&Rc::new(config));
                    return;
                }
            }
        }
        palette::set_active(self.theme);
        if let Ok(config) = serde_json::from_str::<ThemeConfig>(self.theme.config_json()) {
            Theme::change(self.theme.mode(), None, cx);
            Theme::global_mut(cx).apply_config(&Rc::new(config));
        }
    }
}
