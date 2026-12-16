//! Staging is independent of the restart lock so a deferred update never blocks chat.
use super::{chip, spinner, ToastKind};
use crate::ui::UiStyled as _;
use crate::{
    backend, motion, palette as c,
    updater::{self, UpdateState},
    Notification, Workspace,
};
use gpui::*;
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, Icon, IconName, Sizable as _, StyledExt as _,
};

impl Workspace {
    pub(crate) fn check_for_updates(&mut self, interactive: bool, cx: &mut Context<Self>) {
        if !self.update_state.can_check() {
            return;
        }
        self.update_state = UpdateState::Checking;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(updater::check_for_updates());
        });
        cx.spawn(async move |this, cx| {
            let outcome = rx.await.unwrap_or_else(|_| {
                updater::UpdateCheckResult::Failed("Update check interrupted.".into())
            });
            let _ = this.update(cx, |this, cx| {
                match outcome {
                    updater::UpdateCheckResult::Available(info) => {
                        let msg = format!(
                            "VelumCode v{} is available on GitHub (current v{}).",
                            info.version,
                            updater::CURRENT_VERSION
                        );
                        this.update_state = UpdateState::Available(info);
                        this.notifications.push(Notification {
                            tab: None,
                            text: msg,
                            error: false,
                        });
                    }
                    updater::UpdateCheckResult::UpToDate { latest, .. } => {
                        this.update_state = UpdateState::UpToDate { latest };
                    }
                    updater::UpdateCheckResult::Failed(err) => {
                        if interactive {
                            this.update_state = UpdateState::Error(err.clone());
                            this.notifications.push(Notification {
                                tab: None,
                                text: format!("Update check failed: {err}"),
                                error: true,
                            });
                        } else {
                            this.update_state = UpdateState::Idle;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_update(&mut self, cx: &mut Context<Self>) {
        let info = match &mut self.update_state {
            UpdateState::Available(info) => info.clone(),
            UpdateState::Ready { prompt, .. } => {
                *prompt = true;
                cx.notify();
                return;
            }
            UpdateState::Error(_) => return self.check_for_updates(true, cx),
            _ => return,
        };
        self.update_state = UpdateState::Downloading {
            version: info.version.clone(),
            received: 0,
            total: info.size_bytes,
        };
        cx.notify();

        let (tx, mut progress) = futures::channel::mpsc::unbounded();
        let worker = cx.background_executor().spawn(async move {
            let result = updater::stage_installer(&info, |received, total| {
                let _ = tx.unbounded_send((received, total));
            });
            (info, result)
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some((bytes, size)) = progress.next().await {
                if this
                    .update(cx, |this, cx| {
                        if let UpdateState::Downloading {
                            received, total, ..
                        } = &mut this.update_state
                        {
                            *received = bytes;
                            *total = size;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let (info, result) = worker.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(path) => {
                        this.update_state = UpdateState::Ready {
                            info,
                            path,
                            prompt: true,
                        }
                    }
                    Err(err) => this.update_failed(format!("Update download failed: {err}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn update_failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.update_state = UpdateState::Error(message.clone());
        self.notifications.push(Notification {
            tab: None,
            text: message.clone(),
            error: true,
        });
        self.toast(message, ToastKind::Error, cx);
    }

    fn restart_for_update(&mut self, cx: &mut Context<Self>) {
        let Some((info, path)) = self.update_state.restart_candidate() else {
            return;
        };
        if !self.editor.read(cx).dirty_tab_paths().is_empty()
            || !self.editor_split.read(cx).dirty_tab_paths().is_empty()
            || self.notebook.read(cx).is_dirty()
        {
            self.toast(
                "Save your editor and notebook changes before restarting.",
                ToastKind::Info,
                cx,
            );
            return;
        }
        let Some(app) = self.app_handle() else {
            self.toast(
                "The backend is unavailable. Try restarting for the update when it reconnects.",
                ToastKind::Error,
                cx,
            );
            return;
        };
        if let Err(err) = backend::begin_update(&app) {
            self.toast(err, ToastKind::Info, cx);
            return;
        }
        let (info, path) = (info.clone(), path.to_owned());
        self.update_state = UpdateState::Installing {
            version: info.version.clone(),
        };
        cx.notify();
        let worker = cx.background_executor().spawn(async move {
            // Recheck the staged file even when the user deferred for hours.
            let result = backend::flush_history(&app)
                .and_then(|_| updater::launch_verified_installer(&path, &info));
            if result.is_err() {
                backend::cancel_update(&app);
            }
            result
        });
        cx.spawn(async move |this, cx| match worker.await {
            Ok(()) => {
                backend::shutdown_active();
                cx.update(|cx| cx.quit());
            }
            Err(err) => {
                let _ = this.update(cx, |this, cx| {
                    this.update_failed(format!("Could not start update: {err}"), cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn update_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (icon, label, color, tip) = match &self.update_state {
            UpdateState::Available(info) => (
                IconName::ArrowDown,
                "Update ready",
                c::green(),
                format!(
                    "Download and verify v{} · Restart when you choose",
                    info.version
                ),
            ),
            UpdateState::Ready { info, .. } => (
                IconName::RefreshCw,
                "Restart to update",
                c::green(),
                format!("Review restart for v{}", info.version),
            ),
            UpdateState::Error(err) => (
                IconName::RefreshCw,
                "Retry update",
                c::yellow(),
                err.clone(),
            ),
            UpdateState::Downloading {
                received, total, ..
            } => return Some(update_progress(updater::download_label(*received, *total))),
            UpdateState::Installing { .. } => return Some(update_progress("Restarting…".into())),
            UpdateState::Checking => return Some(update_progress("Checking…".into())),
            _ => return None,
        };
        Some(
            motion::fade_in(
                "update-action-in",
                chip("update-chip", icon, label.into(), color)
                    .rounded(px(8.))
                    .bg(color.opacity(0.10))
                    .border_color(color.opacity(0.26))
                    .text_color(color)
                    .font_semibold()
                    .cursor_pointer()
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.open_update(cx))),
            )
            .into_any_element(),
        )
    }

    pub(crate) fn update_prompt(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match &self.update_state {
            UpdateState::Downloading {
                received,
                total: Some(total),
                ..
            } if received < total => {
                let fraction = *received as f32 / *total as f32;
                return Some(
                    div()
                        .flex_none()
                        .w_full()
                        .h(px(2.))
                        .bg(c::accent().opacity(0.12))
                        .child(div().h_full().w(relative(fraction)).bg(c::accent()))
                        .into_any_element(),
                );
            }
            UpdateState::Downloading { .. } | UpdateState::Installing { .. } => {
                return Some(motion::sweep_line("update-sweep", c::accent()).into_any_element());
            }
            _ => {}
        }
        let (info, _) = self.update_state.restart_candidate()?;
        let row = h_flex()
            .flex_none()
            .w_full()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::green().opacity(0.3))
            .child(Icon::new(IconName::Check).small().text_color(c::green()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_label()
                    .text_color(c::text())
                    .child(format!(
                        "Velum Code v{} is verified. Restart now to install?",
                        info.version
                    )),
            )
            .child(
                Button::new("update-later")
                    .small()
                    .ghost()
                    .label("Later")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let UpdateState::Ready { prompt, .. } = &mut this.update_state {
                            *prompt = false;
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("update-restart")
                    .small()
                    .primary()
                    .label("Restart & install")
                    .on_click(cx.listener(|this, _, _, cx| this.restart_for_update(cx))),
            );
        Some(motion::dropdown_drop("update-prompt-in", row).into_any_element())
    }
}

fn update_progress(label: String) -> AnyElement {
    h_flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .px_2()
        .row_compact()
        .rounded(px(8.))
        .bg(c::accent().opacity(0.10))
        .text_meta()
        .font_medium()
        .text_color(c::accent())
        .child(spinner("update-spinner", c::accent()))
        .child(label)
        .into_any_element()
}
