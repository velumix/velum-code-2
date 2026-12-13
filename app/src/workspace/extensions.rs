//! Zed, VS Code (Open VSX), and Velum GitHub plugin management on Workspace.
use gpui::*;

use crate::backend;
use crate::extensions;
use crate::workspace::ToastKind;
use crate::{ExtensionsTab, Workspace};

impl Workspace {
    pub(crate) fn refresh_extensions_view(&mut self, cx: &mut Context<Self>) {
        self.installed_extensions = extensions::load_installed();
        extensions::sync_language_associations(&self.installed_extensions);
        self.load_velum_plugins(cx);
        self.load_velum_skills(cx);
        match self.extensions_tab {
            ExtensionsTab::VelumPlugins => self.load_plugin_catalog(false, cx),
            ExtensionsTab::Skills => self.load_skill_catalog(false, cx),
            ExtensionsTab::BrowseZed | ExtensionsTab::BrowseOpenVsx
                if !self.extensions_loaded_once =>
            {
                self.extensions_loaded_once = true;
                let q = self.extensions_query.read(cx).value().to_string();
                self.search_extensions(q, cx);
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn switch_extensions_tab(&mut self, tab: ExtensionsTab, cx: &mut Context<Self>) {
        self.extensions_tab = tab;
        self.extensions_notice = None;
        match tab {
            ExtensionsTab::VelumMarket => {}
            ExtensionsTab::BrowseZed | ExtensionsTab::BrowseOpenVsx => {
                let q = self.extensions_query.read(cx).value().to_string();
                self.search_extensions(q, cx);
            }
            ExtensionsTab::Installed => {
                self.installed_extensions = extensions::load_installed();
            }
            ExtensionsTab::VelumPlugins => {
                self.load_velum_plugins(cx);
                self.load_plugin_catalog(false, cx);
            }
            ExtensionsTab::Skills => {
                self.load_velum_skills(cx);
                self.load_skill_catalog(false, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn install_market_item(&mut self, item_id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let ws = self.workspace_path();
        match backend::market_install(&app, &item_id, &ws) {
            Ok(val) => {
                let msg = val["message"]
                    .as_str()
                    .unwrap_or("Installed from Velum Market.")
                    .to_owned();
                self.extensions_notice = Some((msg.clone(), false));
                self.toast(msg, ToastKind::Success, cx);
                self.load_velum_skills(cx);
                self.load_bots(cx);
                self.load_automations(cx);
                self.refresh_agent_tools(cx);
            }
            Err(err) => {
                self.extensions_notice = Some((err.clone(), true));
                self.toast(err, ToastKind::Error, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn search_extensions(&mut self, query: String, cx: &mut Context<Self>) {
        let source = match self.extensions_tab {
            ExtensionsTab::BrowseOpenVsx => extensions::ExtensionSource::OpenVsx,
            _ => extensions::ExtensionSource::Zed,
        };
        self.extensions_loading = true;
        self.extensions_notice = None;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = match source {
                extensions::ExtensionSource::Zed => extensions::search_zed(&query),
                extensions::ExtensionSource::OpenVsx => extensions::search_open_vsx(&query, None),
            };
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.extensions_loading = false;
                match res {
                    Ok(items) => {
                        this.extensions_results = items;
                    }
                    Err(err) => {
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn install_extension(
        &mut self,
        item: extensions::MarketplaceItem,
        cx: &mut Context<Self>,
    ) {
        if !self.extensions_installing.insert(item.id.clone()) {
            return;
        }
        self.extensions_notice = Some((format!("Installing {}…", item.name), false));
        let item_id = item.id.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(extensions::install_marketplace_item(&item));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.extensions_installing.remove(&item_id);
                match res {
                    Ok((installed, all)) => {
                        this.installed_extensions = all;
                        let mut parts = Vec::new();
                        if !installed.themes.is_empty() {
                            parts.push(format!("{} color theme(s)", installed.themes.len()));
                        }
                        if !installed.icon_themes.is_empty() {
                            parts.push(format!("{} icon theme(s)", installed.icon_themes.len()));
                        }
                        if !installed.file_associations.is_empty() {
                            parts.push(format!(
                                "{} file association(s)",
                                installed.file_associations.len()
                            ));
                        }
                        if installed.snippet_count > 0 {
                            parts.push(format!("{} snippet pack(s)", installed.snippet_count));
                        }

                        let mut runtime_disabled_note = "";
                        if installed.main_entry.is_some() {
                            parts.push("Node.js runtime (installed disabled)".to_owned());
                            runtime_disabled_note = " Open the Installed tab to review the code-execution warning and explicitly enable it.";
                        }
                        let detail = if parts.is_empty() {
                            "Installed (no color/icon theme or JS entrypoint found)".to_owned()
                        } else {
                            format!("Installed · {}", parts.join(" · "))
                        };
                        let has_themes =
                            !installed.themes.is_empty() || !installed.icon_themes.is_empty();
                        let theme_hint = if has_themes {
                            " Apply themes from Settings or Installed."
                        } else {
                            ""
                        };
                        this.toast(
                            format!("Installed {} v{}", installed.name, installed.version),
                            ToastKind::Success,
                            cx,
                        );
                        this.extensions_notice = Some((
                            format!(
                                "{} v{} — {detail}.{theme_hint}{runtime_disabled_note}",
                                installed.name, installed.version
                            ),
                            false,
                        ));
                    }
                    Err(err) => {
                        this.toast(format!("Install failed: {err}"), ToastKind::Error, cx);
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Gates enabling runtime (`main_entry`) extensions behind an explicit
    /// code-execution confirmation banner before activating in the Node.js host.
    pub(crate) fn request_toggle_extension_enabled(
        &mut self,
        id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let is_runtime = self
            .installed_extensions
            .iter()
            .find(|e| e.id == id)
            .is_some_and(|e| e.main_entry.is_some());
        if enabled && is_runtime {
            self.pending_runtime_ext_enable = Some(id);
            cx.notify();
            return;
        }
        if self.pending_runtime_ext_enable.as_deref() == Some(id.as_str()) {
            self.pending_runtime_ext_enable = None;
        }
        self.toggle_extension_enabled(id, enabled, cx);
    }

    pub(crate) fn confirm_enable_runtime_extension(&mut self, id: String, cx: &mut Context<Self>) {
        self.pending_runtime_ext_enable = None;
        self.apply_extension_enabled(id, true, true, cx);
    }

    pub(crate) fn toggle_extension_enabled(
        &mut self,
        id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.apply_extension_enabled(id, enabled, false, cx);
    }

    fn apply_extension_enabled(
        &mut self,
        id: String,
        enabled: bool,
        approve_runtime: bool,
        cx: &mut Context<Self>,
    ) {
        let res = if enabled && approve_runtime {
            extensions::approve_and_enable_runtime_extension(&id)
        } else {
            extensions::toggle_extension(&id, enabled)
        };
        match res {
            Ok(all) => {
                self.installed_extensions = all;
                self.colab_mcp.clear_active_server();
                self.ext_host.restart();
                self.ext_status_items.clear();
                self.ext_progress = None;
                self.ext_commands.clear();
                self.kernel_listing = crate::ext_host::JupyterListing::default();
                self.activate_runtime_extensions(cx);
                self.apply_theme_to_cx(cx);
                self.explorer.update(cx, |_, cx| cx.notify());
                self.editor.update(cx, |_, cx| cx.notify());
                self.editor_split.update(cx, |_, cx| cx.notify());
                self.extensions_notice = None;
            }
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn remove_extension(&mut self, id: String, cx: &mut Context<Self>) {
        // Stop the Extension Host first so Windows releases file handles on the
        // extension's unpacked directory before `remove_dir_all`.
        let is_runtime = self
            .installed_extensions
            .iter()
            .any(|e| e.id == id && e.main_entry.is_some());
        if is_runtime {
            self.colab_mcp.clear_active_server();
            self.ext_host.restart();
        }
        match extensions::uninstall_extension(&id) {
            Ok(all) => {
                self.installed_extensions = all;
                self.ext_readme_cache.remove(&id);
                if self.pending_runtime_ext_enable.as_deref() == Some(id.as_str()) {
                    self.pending_runtime_ext_enable = None;
                }
                if !is_runtime {
                    self.colab_mcp.clear_active_server();
                    self.ext_host.restart();
                }
                self.ext_status_items.clear();
                self.ext_progress = None;
                self.ext_commands.clear();
                self.kernel_listing = crate::ext_host::JupyterListing::default();
                self.activate_runtime_extensions(cx);
                let mut prefs_changed = false;
                if self
                    .custom_theme_id
                    .as_deref()
                    .is_some_and(|tid| tid.starts_with(&format!("{id}::")))
                {
                    self.custom_theme_id = None;
                    prefs_changed = true;
                }
                if self
                    .icon_theme_id
                    .as_deref()
                    .is_some_and(|tid| tid.starts_with(&format!("{id}::")))
                {
                    self.icon_theme_id = None;
                    prefs_changed = true;
                }
                if prefs_changed {
                    self.save_shell_preferences();
                }
                self.apply_theme_to_cx(cx);
                self.explorer.update(cx, |_, cx| cx.notify());
                self.editor.update(cx, |_, cx| cx.notify());
                self.editor_split.update(cx, |_, cx| cx.notify());
                self.extensions_notice = Some(("Extension uninstalled.".into(), false));
            }
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn open_extensions_folder(&self) {
        let root = extensions::extensions_root();
        let _ = std::fs::create_dir_all(&root);
        if let Some(app) = self.app_handle() {
            let _ = backend::open_path(&app, &root.display().to_string());
        }
    }

    pub(crate) fn load_velum_plugins(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = self.app_handle() {
            self.velum_plugins = backend::plugins_list(&app);
            cx.notify();
        }
    }

    pub(crate) fn preview_velum_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let repo = self.plugin_repo_input.read(cx).value().trim().to_owned();
        if repo.is_empty() {
            self.extensions_notice = Some(("Enter a GitHub repository (owner/repo).".into(), true));
            cx.notify();
            return;
        }
        self.plugin_busy = true;
        self.plugin_preview = None;
        self.extensions_notice = Some((format!("Fetching {repo}…"), false));
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::plugins_preview(&app, &repo, None));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.plugin_busy = false;
                match res {
                    Ok(preview) => {
                        this.extensions_notice = Some((
                            format!(
                                "Reviewed {} v{} — confirm Install below.",
                                preview.manifest.name, preview.manifest.version
                            ),
                            false,
                        ));
                        this.plugin_preview = Some(preview);
                    }
                    Err(err) => {
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn install_velum_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let Some(preview) = self.plugin_preview.clone() else {
            return;
        };
        let repo = preview.origin.repository.clone();
        let digest = preview.digest.clone();
        self.plugin_busy = true;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::plugins_install(&app, &repo, &digest));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.plugin_busy = false;
                match res {
                    Ok(()) => {
                        this.plugin_preview = None;
                        this.load_velum_plugins(cx);
                        this.extensions_notice = Some((
                            format!("Installed Velum plugin {}.", preview.manifest.name),
                            false,
                        ));
                    }
                    Err(err) => this.extensions_notice = Some((err, true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn toggle_velum_plugin(
        &mut self,
        id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::plugins_enable(&app, &id, enabled) {
            Ok(()) => self.load_velum_plugins(cx),
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn remove_velum_plugin(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::plugins_remove(&app, &id) {
            Ok(()) => {
                self.load_velum_plugins(cx);
                self.extensions_notice = Some(("Velum plugin removed.".into(), false));
            }
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn load_plugin_catalog(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::plugins_catalog(&app, refresh));
        });
        cx.spawn(async move |this, cx| {
            let Ok(view) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.plugin_catalog = Some(view);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn preview_velum_plugin_repo(
        &mut self,
        repo: String,
        commit: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        self.plugin_busy = true;
        self.plugin_preview = None;
        self.extensions_notice = Some((format!("Fetching {repo}…"), false));
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::plugins_preview(&app, &repo, commit.as_deref()));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.plugin_busy = false;
                match res {
                    Ok(preview) => {
                        this.extensions_notice = Some((
                            format!(
                                "Reviewed {} v{} — confirm Install below.",
                                preview.manifest.name, preview.manifest.version
                            ),
                            false,
                        ));
                        this.plugin_preview = Some(preview);
                    }
                    Err(err) => {
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn load_velum_skills(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = self.app_handle() {
            self.velum_skills = backend::skills_list(&app);
            cx.notify();
        }
    }

    pub(crate) fn load_skill_catalog(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::skills_catalog(&app, refresh));
        });
        cx.spawn(async move |this, cx| {
            let Ok(view) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.skill_catalog = Some(view);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn search_github_skills(&mut self, cx: &mut Context<Self>) {
        let query = self.skill_search_input.read(cx).value().trim().to_owned();
        if query.is_empty() {
            self.extensions_notice = Some(("Enter a search term for GitHub skills.".into(), true));
            cx.notify();
            return;
        }
        self.skill_busy = true;
        self.extensions_notice = Some((format!("Searching GitHub skills for \"{query}\"…"), false));
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::skills_search_github(&query));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.skill_busy = false;
                match res {
                    Ok(results) => {
                        let count = results.len();
                        this.skill_github_results = results;
                        this.extensions_notice =
                            Some((format!("Found {count} GitHub skill repository(s)."), false));
                    }
                    Err(err) => {
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn preview_velum_skill(&mut self, cx: &mut Context<Self>) {
        let repo = self.skill_repo_input.read(cx).value().trim().to_owned();
        if repo.is_empty() {
            self.extensions_notice =
                Some(("Enter a GitHub skill repository (owner/repo).".into(), true));
            cx.notify();
            return;
        }
        self.preview_velum_skill_repo(repo, None, cx);
    }

    pub(crate) fn preview_velum_skill_repo(
        &mut self,
        repo: String,
        commit: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        self.skill_busy = true;
        self.skill_preview = None;
        self.extensions_notice = Some((format!("Fetching skill {repo}…"), false));
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::skills_preview(&app, &repo, commit.as_deref()));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.skill_busy = false;
                match res {
                    Ok(preview) => {
                        this.extensions_notice = Some((
                            format!(
                                "Reviewed skill {} v{} — confirm Install below.",
                                preview.manifest.name, preview.manifest.version
                            ),
                            false,
                        ));
                        this.skill_preview = Some(preview);
                    }
                    Err(err) => {
                        this.extensions_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn install_velum_skill(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let Some(preview) = self.skill_preview.clone() else {
            return;
        };
        let repo = preview.origin.repository.clone();
        let digest = preview.digest.clone();
        self.skill_busy = true;
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::skills_install(&app, &repo, &digest));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.skill_busy = false;
                match res {
                    Ok(()) => {
                        this.skill_preview = None;
                        this.load_velum_skills(cx);
                        this.extensions_notice =
                            Some((format!("Installed skill {}.", preview.manifest.name), false));
                    }
                    Err(err) => this.extensions_notice = Some((err, true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn toggle_velum_skill(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::skills_enable(&app, &id, enabled) {
            Ok(()) => self.load_velum_skills(cx),
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn remove_velum_skill(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::skills_remove(&app, &id) {
            Ok(()) => {
                for thread in &mut self.threads {
                    thread.skill_ids.retain(|s| s != &id);
                }
                self.load_velum_skills(cx);
                self.extensions_notice = Some(("Skill removed.".into(), false));
            }
            Err(err) => self.extensions_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn save_local_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let name = self.skill_local_name.read(cx).value().trim().to_owned();
        let description = self.skill_local_desc.read(cx).value().trim().to_owned();
        let body = self.skill_local_body.read(cx).value().trim().to_owned();
        if name.is_empty() || body.is_empty() {
            self.extensions_notice = Some((
                "Enter both a skill name and Markdown instructions.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        let draft = backend::SkillLocalDraft {
            id: None,
            name: name.clone(),
            description,
            tags: Vec::new(),
            body,
        };
        match backend::skills_save_local(&app, draft) {
            Ok(saved) => {
                self.skill_local_name
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.skill_local_desc
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.skill_local_body
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.skill_local_open = false;
                self.load_velum_skills(cx);
                self.extensions_notice = Some((
                    format!("Saved local skill \"{}\".", saved.manifest.name),
                    false,
                ));
            }
            Err(err) => {
                self.extensions_notice = Some((err, true));
            }
        }
        cx.notify();
    }

    /// Toggles a skill on/off for the active agent conversation and syncs the backend session.
    pub(crate) fn toggle_thread_skill(&mut self, skill_id: String, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(self.active) else {
            return;
        };
        if let Some(pos) = thread.skill_ids.iter().position(|s| s == &skill_id) {
            thread.skill_ids.remove(pos);
        } else {
            thread.skill_ids.push(skill_id);
        }
        let ids = thread.skill_ids.clone();
        let tab = thread.tab.clone();
        if let (Some(app), Some(tab_id)) = (self.app_handle(), tab) {
            if let Ok(sanitized) = backend::configure_skills(&app, &tab_id, ids) {
                if let Some(t) = self.threads.get_mut(self.active) {
                    t.skill_ids = sanitized;
                }
            }
        }
        cx.notify();
    }
}
