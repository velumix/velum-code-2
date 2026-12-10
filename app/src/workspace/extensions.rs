//! Zed, VS Code (Open VSX), and Velum GitHub plugin management on Workspace.
use gpui::*;
use gpui_component::ThemeMode;

use crate::backend;
use crate::extensions;
use crate::workspace::ToastKind;
use crate::{ExtensionsTab, Workspace};

impl Workspace {
    pub(crate) fn refresh_extensions_view(&mut self, cx: &mut Context<Self>) {
        self.installed_extensions = extensions::load_installed();
        extensions::sync_language_associations(&self.installed_extensions);
        self.load_velum_plugins(cx);
        if !self.extensions_loaded_once
            && matches!(
                self.extensions_tab,
                ExtensionsTab::BrowseZed | ExtensionsTab::BrowseOpenVsx
            )
        {
            self.extensions_loaded_once = true;
            let q = self.extensions_query.read(cx).value().to_string();
            self.search_extensions(q, cx);
        }
        cx.notify();
    }

    pub(crate) fn switch_extensions_tab(&mut self, tab: ExtensionsTab, cx: &mut Context<Self>) {
        self.extensions_tab = tab;
        self.extensions_notice = None;
        match tab {
            ExtensionsTab::BrowseZed | ExtensionsTab::BrowseOpenVsx => {
                let q = self.extensions_query.read(cx).value().to_string();
                self.search_extensions(q, cx);
            }
            ExtensionsTab::Installed => {
                self.installed_extensions = extensions::load_installed();
            }
            ExtensionsTab::VelumPlugins => {
                self.load_velum_plugins(cx);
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

                        // Auto-activate the first contributed icon theme or color theme immediately!
                        let want_light = this.theme.mode() == ThemeMode::Light;
                        if let Some(icon_theme) = installed
                            .icon_themes
                            .iter()
                            .find(|t| t.is_light == want_light)
                            .or_else(|| installed.icon_themes.first())
                        {
                            if let Ok(count) = extensions::set_active_icon_theme(Some(icon_theme)) {
                                this.icon_theme_id = Some(icon_theme.id.clone());
                                this.save_shell_preferences();
                                this.explorer.update(cx, |_, cx| cx.notify());
                                this.editor.update(cx, |_, cx| cx.notify());
                                this.editor_split.update(cx, |_, cx| cx.notify());
                                parts.push(format!(
                                    "activated '{}' ({count} icons)",
                                    icon_theme.name
                                ));
                            }
                        }
                        if let Some(color_theme) = installed
                            .themes
                            .iter()
                            .find(|t| t.is_light == want_light)
                            .or_else(|| installed.themes.first())
                        {
                            this.custom_theme_id = Some(color_theme.id.clone());
                            this.apply_theme_to_cx(cx);
                            this.save_shell_preferences();
                            parts.push(format!("activated '{}'", color_theme.name));
                        }

                        let detail = if parts.is_empty() {
                            "Installed (no color/icon theme or file-type grammar found; note: VS Code JS / Zed WASM runtime extensions require native LSP toolchains in Settings)".to_owned()
                        } else {
                            format!("Installed & {}", parts.join(" · "))
                        };
                        this.toast(
                            format!("Installed {} v{}", installed.name, installed.version),
                            ToastKind::Success,
                            cx,
                        );
                        this.extensions_notice = Some((
                            format!("{} v{} — {detail}.", installed.name, installed.version),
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

    pub(crate) fn toggle_extension_enabled(
        &mut self,
        id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        match extensions::toggle_extension(&id, enabled) {
            Ok(all) => {
                self.installed_extensions = all;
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
        match extensions::uninstall_extension(&id) {
            Ok(all) => {
                self.installed_extensions = all;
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
}
