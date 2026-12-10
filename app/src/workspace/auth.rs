//! Provider & GitHub authentication flows for the Settings panel:
//! live auth status scanning, Claude Code OAuth, Antigravity Google OAuth,
//! OpenAI Codex OAuth (browser + device code), Muse Meta OAuth, MiMo OAuth,
//! GitHub OAuth device flow + encrypted PAT, encrypted SubQ API key storage,
//! and interactive terminal CLI auth launchers (e.g. OpenCode multi-provider OAuth).
use std::time::Duration;

use gpui::*;

use crate::backend::{self, AuthSnapshot, Provider};
use crate::{Notification, Workspace};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OAuthTarget {
    Provider(Provider),
    GitHub,
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveOAuthFlow {
    pub target: OAuthTarget,
    pub session_id: String,
    pub phase: String,
    pub url: Option<String>,
    pub device_code: Option<String>,
    pub message: String,
}

impl ActiveOAuthFlow {
    pub(crate) fn is_running(&self) -> bool {
        matches!(
            self.phase.as_str(),
            "starting" | "browser" | "device" | "code" | "verifying"
        )
    }
}

impl Workspace {
    /// Refreshes CLI installation status and live authentication state across
    /// all providers (Claude, Antigravity, Codex, Muse, OpenCode, MiMo, SubQ) and GitHub.
    pub(crate) fn refresh_provider_auth(&mut self, cx: &mut Context<Self>) {
        if self.auth_loading {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.auth_loading = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let providers = backend::providers();
            let overview = backend::provider_auth_overview(&app);
            let _ = tx.send((providers, overview));
        });
        cx.spawn(async move |this, cx| {
            let Ok((providers, overview)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auth_loading = false;
                this.provider_list = Some(providers);
                this.auth_overview = overview;
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_oauth_flow(
        &mut self,
        target: OAuthTarget,
        starting_msg: &'static str,
        launcher: impl FnOnce(backend::AppHandle, String) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            self.auth_notice = Some(("Agent backend is still starting.".into(), true));
            cx.notify();
            return;
        };
        self.cancel_active_oauth(cx);
        let session_id = backend::new_auth_session_id();
        self.active_oauth = Some(ActiveOAuthFlow {
            target,
            session_id: session_id.clone(),
            phase: "starting".into(),
            url: None,
            device_code: None,
            message: starting_msg.into(),
        });
        self.auth_notice = None;
        cx.notify();

        let id_start = session_id.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(launcher(app, id_start));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| match res {
                Ok(()) => this.poll_oauth_session(target, session_id, cx),
                Err(err) => {
                    this.active_oauth = None;
                    this.auth_notice = Some((err, true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn start_claude_login(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        self.begin_oauth_flow(
            OAuthTarget::Provider(Provider::Claude),
            "Launching Claude Code OAuth…",
            move |app, id| backend::claude_login_start(&app, &id, Some(mode)),
            cx,
        );
    }

    pub(crate) fn logout_claude(&mut self, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.auth_notice = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::claude_auth_logout());
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auth_busy = false;
                match res {
                    Ok(status) => {
                        this.auth_overview.claude = Some(status);
                        this.auth_notice = Some(("Signed out of Claude Code.".into(), false));
                    }
                    Err(err) => {
                        this.auth_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_antigravity_login(&mut self, cx: &mut Context<Self>) {
        self.begin_oauth_flow(
            OAuthTarget::Provider(Provider::Antigravity),
            "Preparing Antigravity Google OAuth…",
            move |app, id| backend::antigravity_login_start(&app, &id),
            cx,
        );
    }

    pub(crate) fn submit_antigravity_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        let Some(flow) = self
            .active_oauth
            .as_ref()
            .filter(|f| f.target == OAuthTarget::Provider(Provider::Antigravity))
        else {
            return;
        };
        let session_id = flow.session_id.clone();
        let code = self.auth_code_input.read(cx).value().trim().to_owned();
        if code.is_empty() {
            self.auth_notice = Some((
                "Paste the authorization code from Google first.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        self.auth_code_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        match backend::antigravity_login_submit(&app, &session_id, &code) {
            Ok(()) => {
                if let Some(flow) = self.active_oauth.as_mut() {
                    flow.phase = "verifying".into();
                    flow.url = None;
                    flow.message = "Verifying authorization code…".into();
                }
                self.auth_notice = None;
            }
            Err(err) => {
                self.auth_notice = Some((err, true));
            }
        }
        cx.notify();
    }

    pub(crate) fn start_codex_login(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        let msg = if mode == "device" {
            "Starting Codex device-code OAuth…"
        } else {
            "Launching OpenAI Codex OAuth…"
        };
        self.begin_oauth_flow(
            OAuthTarget::Provider(Provider::Codex),
            msg,
            move |app, id| backend::codex_login_start(&app, &id, Some(mode)),
            cx,
        );
    }

    pub(crate) fn logout_codex(&mut self, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.auth_notice = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::codex_auth_logout());
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auth_busy = false;
                match res {
                    Ok(status) => {
                        this.auth_overview.codex = status;
                        this.auth_notice = Some(("Signed out of Codex.".into(), false));
                    }
                    Err(err) => {
                        this.auth_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_muse_login(&mut self, cx: &mut Context<Self>) {
        self.begin_oauth_flow(
            OAuthTarget::Provider(Provider::Muse),
            "Launching Muse OAuth sign-in…",
            move |app, id| backend::muse_login_start(&app, &id),
            cx,
        );
    }

    pub(crate) fn logout_muse(&mut self, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.auth_notice = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::muse_auth_logout());
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auth_busy = false;
                match res {
                    Ok(status) => {
                        this.auth_overview.muse = status;
                        this.auth_notice = Some(("Signed out of Muse.".into(), false));
                    }
                    Err(err) => {
                        this.auth_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_mimo_login(&mut self, cx: &mut Context<Self>) {
        self.begin_oauth_flow(
            OAuthTarget::Provider(Provider::MiMo),
            "Launching MiMo OAuth sign-in…",
            move |app, id| backend::mimo_login_start(&app, &id),
            cx,
        );
    }

    pub(crate) fn logout_mimo(&mut self, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.auth_notice = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::mimo_auth_logout());
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auth_busy = false;
                match res {
                    Ok(status) => {
                        this.auth_overview.mimo = status;
                        this.auth_notice = Some(("Signed out of MiMo.".into(), false));
                    }
                    Err(err) => {
                        this.auth_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_github_oauth(&mut self, cx: &mut Context<Self>) {
        self.begin_oauth_flow(
            OAuthTarget::GitHub,
            "Starting GitHub OAuth device flow…",
            move |app, id| backend::github_oauth_start(&app, &id),
            cx,
        );
    }

    pub(crate) fn logout_github_cli(&mut self, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.auth_notice = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::github_cli_logout());
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auth_busy = false;
                match res {
                    Ok(()) => {
                        this.auth_notice = Some(("Signed out of GitHub CLI OAuth.".into(), false));
                        this.refresh_provider_auth(cx);
                    }
                    Err(err) => {
                        this.auth_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn cancel_active_oauth(&mut self, cx: &mut Context<Self>) {
        let Some(flow) = self.active_oauth.take() else {
            return;
        };
        if let Some(app) = self.app_handle() {
            match flow.target {
                OAuthTarget::Provider(Provider::Claude) => {
                    backend::claude_login_cancel(&app, &flow.session_id);
                }
                OAuthTarget::Provider(Provider::Antigravity) => {
                    backend::antigravity_login_cancel(&app, &flow.session_id);
                }
                _ => backend::oauth_login_cancel(&app, &flow.session_id),
            }
        }
        cx.notify();
    }

    fn poll_oauth_session(
        &mut self,
        target: OAuthTarget,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let mut opened_url = false;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                let snap: Result<AuthSnapshot, String> = match target {
                    OAuthTarget::Provider(Provider::Claude) => {
                        backend::claude_login_status(&app, &session_id)
                    }
                    OAuthTarget::Provider(Provider::Antigravity) => {
                        backend::antigravity_login_status(&app, &session_id)
                    }
                    _ => backend::oauth_login_status(&app, &session_id),
                };
                let mut keep_polling = false;
                let updated = this.update(cx, |this, cx| {
                    let same_session = this
                        .active_oauth
                        .as_ref()
                        .is_some_and(|f| f.session_id == session_id);
                    if !same_session {
                        return;
                    }
                    match snap {
                        Ok(snapshot) => {
                            if !opened_url {
                                if let Some(url) = snapshot.url.as_deref() {
                                    opened_url = true;
                                    crate::workspace::open_external_url(url);
                                }
                            }
                            let is_active = matches!(
                                snapshot.phase,
                                "starting" | "browser" | "device" | "code" | "verifying"
                            );
                            if is_active {
                                keep_polling = true;
                                if let Some(flow) = this.active_oauth.as_mut() {
                                    flow.phase = snapshot.phase.to_owned();
                                    flow.url = snapshot.url;
                                    flow.device_code = snapshot.device_code;
                                    flow.message = snapshot.message.to_owned();
                                }
                            } else {
                                this.active_oauth = None;
                                let is_err = snapshot.phase == "error";
                                this.auth_notice = Some((snapshot.message.to_owned(), is_err));
                                if snapshot.phase == "complete" {
                                    this.notifications.push(Notification {
                                        tab: None,
                                        text: snapshot.message.to_owned(),
                                        error: false,
                                    });
                                    this.refresh_provider_auth(cx);
                                    if let OAuthTarget::Provider(provider) = target {
                                        this.ensure_catalog(provider, cx);
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            this.active_oauth = None;
                            this.auth_notice = Some((err, true));
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() || !keep_polling {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn save_subq_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let key = self.subq_key_input.read(cx).value().trim().to_owned();
        if key.is_empty() {
            self.auth_notice = Some(("Paste your SubQ API key first.".into(), true));
            cx.notify();
            return;
        }
        self.subq_key_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.auth_busy = true;
        self.auth_notice = Some(("Verifying SubQ API key…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::subq_key_save(&app, &key));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auth_busy = false;
                match res {
                    Ok(status) => {
                        this.auth_overview.subq = status;
                        this.auth_overview.opencode.signed_in = true;
                        this.auth_notice = Some((
                            "SubQ API key verified and saved (encrypted). Also feeds OpenCode."
                                .into(),
                            false,
                        ));
                        this.refresh_provider_auth(cx);
                    }
                    Err(err) => {
                        this.auth_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn clear_subq_api_key(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::subq_key_clear(&app) {
            Ok(status) => {
                self.auth_overview.subq = status;
                self.auth_notice = Some(("Cleared saved SubQ API key.".into(), false));
                self.refresh_provider_auth(cx);
            }
            Err(err) => {
                self.auth_notice = Some((err, true));
            }
        }
        cx.notify();
    }

    pub(crate) fn save_github_pat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let token = self.github_pat_input.read(cx).value().trim().to_owned();
        if token.is_empty() {
            self.auth_notice = Some(("Paste a GitHub Personal Access Token first.".into(), true));
            cx.notify();
            return;
        }
        self.github_pat_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.auth_busy = true;
        self.auth_notice = Some(("Verifying GitHub token…".into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(backend::github_save_pat(&app, &token));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.auth_busy = false;
                match res {
                    Ok(profile) => {
                        this.auth_overview.github.has_pat = true;
                        this.auth_overview.github.active_source = "pat".into();
                        this.auth_overview.github.cli_account = Some(profile.login.clone());
                        this.auth_notice = Some((
                            format!(
                                "GitHub token verified for @{} and saved (encrypted).",
                                profile.login
                            ),
                            false,
                        ));
                    }
                    Err(err) => {
                        this.auth_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn clear_github_pat(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::github_clear_pat(&app) {
            Ok(()) => {
                self.auth_notice = Some(("Cleared saved GitHub PAT.".into(), false));
                self.refresh_provider_auth(cx);
            }
            Err(err) => {
                self.auth_notice = Some((err, true));
            }
        }
        cx.notify();
    }

    /// Launches a provider's native interactive CLI login inside Velum's docked terminal.
    pub(crate) fn launch_provider_cli_login(
        &mut self,
        provider: Provider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = provider.login_cli_command() else {
            crate::workspace::open_external_url(provider.setup_url());
            return;
        };
        self.new_terminal_tab(window, cx);
        if let Some(dock) = &self.terminal {
            let line = format!("{cmd}\r");
            dock.update(cx, |d, cx| d.send_input_to_active(&line, window, cx));
        }
        self.auth_notice = Some((
            format!(
                "Opened `{cmd}` in the terminal below. Click Refresh Auth once sign-in finishes."
            ),
            false,
        ));
        cx.notify();
    }

    /// Launches a provider's interactive CLI logout inside Velum's docked terminal.
    pub(crate) fn launch_provider_cli_logout(
        &mut self,
        provider: Provider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = provider.logout_cli_command() else {
            return;
        };
        self.new_terminal_tab(window, cx);
        if let Some(dock) = &self.terminal {
            let line = format!("{cmd}\r");
            dock.update(cx, |d, cx| d.send_input_to_active(&line, window, cx));
        }
        self.auth_notice = Some((
            format!(
                "Opened `{cmd}` in the terminal below. Click Refresh Auth once sign-out finishes."
            ),
            false,
        ));
        cx.notify();
    }
}
