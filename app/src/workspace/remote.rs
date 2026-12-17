//! Remote & Mobile Companion Access (Tailscale, LAN Wi-Fi, Cloudflare Tunnel & Android USB):
//! 1-click connect & native GPUI QR code pairing, live Tailscale diagnostics, per-transport
//! background status probes, off-UI-thread pairing/approval/revocation, and paired device management.
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};

use crate::backend;
use crate::ui::UiStyled as _;
use crate::workspace::spinner;
use crate::{palette as c, Workspace, MONO};

const TAILSCALE_DOWNLOAD_URL: &str = "https://tailscale.com/download";
const TAILSCALE_ADMIN_DNS_URL: &str = "https://login.tailscale.com/admin/dns";
const QR_DISPLAY_PX: f32 = 220.0;
const QR_QUIET_ZONE_MODULES: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RemoteTransportTab {
    #[default]
    Tailscale,
    Lan,
    Tunnel,
    Usb,
}

impl RemoteTransportTab {
    fn label(self) -> &'static str {
        match self {
            Self::Tailscale => "Tailscale",
            Self::Lan => "LAN Wi-Fi",
            Self::Tunnel => "Cloudflare Tunnel",
            Self::Usb => "Android USB",
        }
    }

    fn pill_label(self) -> &'static str {
        match self {
            Self::Tailscale => "Tailscale (Recommended · Full Control)",
            Self::Lan => "LAN Wi-Fi (View-Only)",
            Self::Tunnel => "Cloudflare Tunnel",
            Self::Usb => "Android USB",
        }
    }

    fn pairing_badge(self) -> &'static str {
        match self {
            Self::Tailscale => "TAILSCALE PAIRING · FULL CONTROL",
            Self::Lan => "LAN WI-FI PAIRING · VIEW-ONLY (8H)",
            Self::Tunnel => "CLOUDFLARE TUNNEL · FULL CONTROL",
            Self::Usb => "ANDROID USB PAIRING",
        }
    }
}

#[derive(Default)]
pub(crate) struct RemoteUiState {
    pub selected_transport: RemoteTransportTab,
    pub invite_transport: Option<RemoteTransportTab>,
    pub invite_qr_modules: Option<Arc<Vec<bool>>>,
    pub invite_initial_device_count: usize,
    pub countdown_gen: u64,
    pub tailscale_busy: bool,
    pub lan_busy: bool,
    pub tunnel_busy: bool,
    pub usb_busy: bool,
    pub action_busy: bool,
}

impl RemoteUiState {
    fn is_transport_busy(&self, transport: RemoteTransportTab) -> bool {
        match transport {
            RemoteTransportTab::Tailscale => self.tailscale_busy,
            RemoteTransportTab::Lan => self.lan_busy,
            RemoteTransportTab::Tunnel => self.tunnel_busy,
            RemoteTransportTab::Usb => self.usb_busy,
        }
    }

    fn set_transport_busy(&mut self, transport: RemoteTransportTab, busy: bool) {
        match transport {
            RemoteTransportTab::Tailscale => self.tailscale_busy = busy,
            RemoteTransportTab::Lan => self.lan_busy = busy,
            RemoteTransportTab::Tunnel => self.tunnel_busy = busy,
            RemoteTransportTab::Usb => self.usb_busy = busy,
        }
    }

    fn any_probe_busy(&self) -> bool {
        self.tailscale_busy || self.lan_busy || self.usb_busy
    }

    fn any_busy(&self) -> bool {
        self.tailscale_busy || self.lan_busy || self.tunnel_busy || self.usb_busy || self.action_busy
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_pairing_code(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.len() == 6 {
        format!("{} {}", &trimmed[..3], &trimmed[3..])
    } else {
        trimmed.to_owned()
    }
}

fn format_countdown(remaining_secs: u64) -> String {
    format!("{}:{:02}", remaining_secs / 60, remaining_secs % 60)
}

/// Crisp, high-DPI native GPUI QR code renderer on a pure white rounded card with a
/// 4-module quiet zone so phone cameras scan reliably in every dark and light theme.
pub(crate) fn qr_code_element(size: usize, modules: Arc<Vec<bool>>, px_size: f32) -> AnyElement {
    div()
        .size(px(px_size))
        .flex_none()
        .rounded(px(12.))
        .bg(rgb(0xffffff))
        .border_1()
        .border_color(rgba(0x00000024))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let light = Hsla::from(rgb(0xffffff));
                    let dark = Hsla::from(rgb(0x000000));
                    window.paint_quad(fill(bounds, light));
                    if size == 0 || modules.len() < size * size {
                        return;
                    }
                    let total_modules = (size + QR_QUIET_ZONE_MODULES * 2) as f32;
                    let width = f32::from(bounds.size.width);
                    let height = f32::from(bounds.size.height);
                    let side = width.min(height);
                    let cell = side / total_modules;
                    if cell <= 0.0 {
                        return;
                    }
                    let origin_x = f32::from(bounds.origin.x) + (width - side) * 0.5;
                    let origin_y = f32::from(bounds.origin.y) + (height - side) * 0.5;
                    for row in 0..size {
                        let y0 = (origin_y + (row + QR_QUIET_ZONE_MODULES) as f32 * cell).round();
                        let y1 =
                            (origin_y + (row + QR_QUIET_ZONE_MODULES + 1) as f32 * cell).round();
                        let h = (y1 - y0).max(1.0);
                        let row_offset = row * size;
                        let mut col = 0;
                        while col < size {
                            if !modules[row_offset + col] {
                                col += 1;
                                continue;
                            }
                            let start = col;
                            while col < size && modules[row_offset + col] {
                                col += 1;
                            }
                            let x0 =
                                (origin_x + (start + QR_QUIET_ZONE_MODULES) as f32 * cell).round();
                            let x1 =
                                (origin_x + (col + QR_QUIET_ZONE_MODULES) as f32 * cell).round();
                            let w = (x1 - x0).max(1.0);
                            window.paint_quad(fill(
                                Bounds::new(point(px(x0), px(y0)), gpui::size(px(w), px(h))),
                                dark,
                            ));
                        }
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn status_pill(label: impl Into<SharedString>, color: Hsla) -> impl IntoElement {
    h_flex()
        .px_2()
        .py_0p5()
        .gap_1()
        .rounded_full()
        .bg(c::bg())
        .border_1()
        .border_color(c::border())
        .items_center()
        .flex_none()
        .child(div().size(px(6.)).rounded_full().bg(color))
        .child(div().text_caption().text_color(color).child(label.into()))
}

fn diag_chip(
    label: &'static str,
    value: impl Into<SharedString>,
    color: Hsla,
    ok: bool,
) -> impl IntoElement {
    h_flex()
        .px_2p5()
        .py_1()
        .gap_1p5()
        .radius_control()
        .bg(c::bg())
        .border_1()
        .border_color(if ok { c::border() } else { color.opacity(0.45) })
        .items_center()
        .child(
            Icon::new(if ok {
                IconName::CircleCheck
            } else {
                IconName::TriangleAlert
            })
            .xsmall()
            .text_color(color),
        )
        .child(div().text_caption().text_color(c::text_subtle()).child(label))
        .child(
            div()
                .text_caption()
                .font_medium()
                .text_color(c::text())
                .child(value.into()),
        )
}

impl Workspace {
    fn sync_remote_busy(&mut self) {
        self.remote_busy = self.remote_ui.any_busy();
    }

    fn clear_remote_invite(&mut self) {
        self.remote_invite = None;
        self.remote_ui.invite_transport = None;
        self.remote_ui.invite_qr_modules = None;
        self.remote_ui.countdown_gen = self.remote_ui.countdown_gen.wrapping_add(1);
    }

    fn set_remote_invite(
        &mut self,
        transport: RemoteTransportTab,
        inv: backend::RemoteInvitation,
        cx: &mut Context<Self>,
    ) {
        let expires_at = inv.expires_at;
        let qr_modules = Arc::new(inv.qr_modules.clone());
        self.remote_invite = Some(inv);
        self.remote_ui.selected_transport = transport;
        self.remote_ui.invite_transport = Some(transport);
        self.remote_ui.invite_qr_modules = Some(qr_modules);
        self.remote_ui.invite_initial_device_count =
            self.remote_status.as_ref().map_or(0, |s| s.devices.len());
        self.remote_ui.countdown_gen = self.remote_ui.countdown_gen.wrapping_add(1);
        let generation = self.remote_ui.countdown_gen;

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.remote_ui.countdown_gen != generation || this.remote_invite.is_none()
                        {
                            return false;
                        }
                        cx.notify();
                        now_unix_secs() < expires_at
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn reconcile_invite_with_status(&mut self, status: &backend::RemoteStatus) {
        if self.remote_invite.is_none() {
            return;
        }
        let transport_disabled = match self.remote_ui.invite_transport {
            Some(RemoteTransportTab::Tailscale) => !status.enabled,
            Some(RemoteTransportTab::Lan) => !status.lan_enabled,
            Some(RemoteTransportTab::Tunnel) => !status.tunnel_enabled,
            Some(RemoteTransportTab::Usb) => status.usb.is_none(),
            None => false,
        };
        if transport_disabled {
            self.clear_remote_invite();
            return;
        }
        if status.pending.is_none()
            && status.devices.len() > self.remote_ui.invite_initial_device_count
        {
            self.clear_remote_invite();
            self.remote_notice = Some(("Phone paired successfully.".into(), false));
        }
    }

    /// Fast in-memory snapshot refresh (triggered on `remote-status` events).
    pub(crate) fn sync_remote_snapshot(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = self.app_handle() {
            let status = backend::remote_status(&app);
            self.reconcile_invite_with_status(&status);
            self.remote_status = Some(status);
            cx.notify();
        }
    }

    /// Independent parallel background probes of LAN, Tailscale, and USB ADB transports
    /// so slow `adb` or `tailscale` commands never block other transports.
    pub(crate) fn refresh_remote_status(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };

        // 1. LAN probe (instant local socket check)
        if !self.remote_ui.lan_busy {
            self.remote_ui.lan_busy = true;
            let app_lan = app.clone();
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(backend::remote_lan_check(&app_lan));
            });
            cx.spawn(async move |this, cx| {
                let Ok(status) = rx.await else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.remote_ui.lan_busy = false;
                    this.sync_remote_busy();
                    this.reconcile_invite_with_status(&status);
                    this.remote_status = Some(status);
                    cx.notify();
                });
            })
            .detach();
        }

        // 2. Tailscale probe (independent of LAN & ADB)
        if !self.remote_ui.tailscale_busy {
            self.remote_ui.tailscale_busy = true;
            let app_ts = app.clone();
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(backend::remote_check_tailscale(&app_ts));
            });
            cx.spawn(async move |this, cx| {
                let Ok(status) = rx.await else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.remote_ui.tailscale_busy = false;
                    this.sync_remote_busy();
                    this.reconcile_invite_with_status(&status);
                    this.remote_status = Some(status);
                    cx.notify();
                });
            })
            .detach();
        }

        // 3. Android USB ADB probe (independent so slow `adb` never blocks Tailscale/LAN/Tunnel)
        if !self.remote_ui.usb_busy {
            self.remote_ui.usb_busy = true;
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let _ = tx.send(backend::remote_usb_devices().unwrap_or_default());
            });
            cx.spawn(async move |this, cx| {
                let Ok(usb_devices) = rx.await else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.remote_ui.usb_busy = false;
                    this.sync_remote_busy();
                    this.remote_usb_devices = usb_devices;
                    cx.notify();
                });
            })
            .detach();
        }

        self.sync_remote_busy();
        cx.notify();
    }

    pub(crate) fn quick_connect_remote(
        &mut self,
        transport: RemoteTransportTab,
        cx: &mut Context<Self>,
    ) {
        if self.remote_ui.is_transport_busy(transport) {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        let pending_msg = match transport {
            RemoteTransportTab::Tailscale => {
                "Starting Tailscale Serve (up to 25s on first HTTPS cert) & generating QR…"
            }
            RemoteTransportTab::Lan => "Starting LAN companion server & generating QR…",
            RemoteTransportTab::Tunnel => "Starting Cloudflare Tunnel & generating QR…",
            RemoteTransportTab::Usb => return,
        };
        self.remote_ui.selected_transport = transport;
        self.remote_ui.set_transport_busy(transport, true);
        self.sync_remote_busy();
        self.remote_notice = Some((pending_msg.into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = match transport {
                RemoteTransportTab::Tailscale => backend::remote_tailscale_connect(&app),
                RemoteTransportTab::Lan => backend::remote_lan_connect(&app),
                RemoteTransportTab::Tunnel => backend::remote_tunnel_connect(&app),
                RemoteTransportTab::Usb => Err("Select a USB device to connect.".into()),
            };
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.remote_ui.set_transport_busy(transport, false);
                this.sync_remote_busy();
                match res {
                    Ok((status, inv)) => {
                        this.remote_status = Some(status);
                        this.set_remote_invite(transport, inv, cx);
                        this.remote_notice = Some((
                            format!("{} QR ready — scan with your phone.", transport.label()),
                            false,
                        ));
                    }
                    Err(err) => {
                        if let Some(app) = this.app_handle() {
                            this.remote_status = Some(backend::remote_status(&app));
                        }
                        this.remote_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_remote_lan(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !enabled && self.remote_ui.invite_transport == Some(RemoteTransportTab::Lan) {
            self.clear_remote_invite();
        }
        self.run_remote_transport_op(
            RemoteTransportTab::Lan,
            if enabled {
                "Starting LAN companion server…"
            } else {
                "Stopping LAN companion server…"
            },
            move |app| backend::remote_lan_enable(&app, enabled),
            cx,
        );
    }

    pub(crate) fn toggle_remote_tailscale(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !enabled && self.remote_ui.invite_transport == Some(RemoteTransportTab::Tailscale) {
            self.clear_remote_invite();
        }
        self.run_remote_transport_op(
            RemoteTransportTab::Tailscale,
            if enabled {
                "Starting Tailscale companion server…"
            } else {
                "Stopping Tailscale companion server…"
            },
            move |app| backend::remote_enable(&app, enabled),
            cx,
        );
    }

    pub(crate) fn toggle_remote_tunnel(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !enabled && self.remote_ui.invite_transport == Some(RemoteTransportTab::Tunnel) {
            self.clear_remote_invite();
        }
        self.run_remote_transport_op(
            RemoteTransportTab::Tunnel,
            if enabled {
                "Starting Cloudflare Tunnel…"
            } else {
                "Stopping Cloudflare Tunnel…"
            },
            move |app| backend::remote_tunnel_enable(&app, enabled),
            cx,
        );
    }

    pub(crate) fn connect_remote_usb(&mut self, serial: String, cx: &mut Context<Self>) {
        self.run_remote_transport_op(
            RemoteTransportTab::Usb,
            "Connecting Android USB companion…",
            move |app| backend::remote_usb_connect(&app, &serial),
            cx,
        );
    }

    pub(crate) fn disconnect_remote_usb(&mut self, cx: &mut Context<Self>) {
        self.run_remote_transport_op(
            RemoteTransportTab::Usb,
            "Disconnecting USB companion…",
            move |app| Ok(backend::remote_usb_disconnect(&app)),
            cx,
        );
    }

    fn run_remote_transport_op(
        &mut self,
        transport: RemoteTransportTab,
        pending_msg: &'static str,
        op: impl FnOnce(backend::AppHandle) -> Result<backend::RemoteStatus, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.remote_ui.is_transport_busy(transport) {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.remote_ui.set_transport_busy(transport, true);
        self.sync_remote_busy();
        self.remote_notice = Some((pending_msg.into(), false));
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(op(app));
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.remote_ui.set_transport_busy(transport, false);
                this.sync_remote_busy();
                match res {
                    Ok(status) => {
                        this.reconcile_invite_with_status(&status);
                        this.remote_status = Some(status);
                        this.remote_notice = None;
                    }
                    Err(err) => {
                        if let Some(app) = this.app_handle() {
                            this.remote_status = Some(backend::remote_status(&app));
                        }
                        this.remote_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_pair_op(
        &mut self,
        transport: RemoteTransportTab,
        ready_msg: &'static str,
        op: impl FnOnce(backend::AppHandle) -> Result<backend::RemoteInvitation, String>
            + Send
            + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.remote_ui.is_transport_busy(transport) {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.remote_ui.selected_transport = transport;
        self.remote_ui.set_transport_busy(transport, true);
        self.sync_remote_busy();
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = op(app.clone()).map(|inv| (backend::remote_status(&app), inv));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.remote_ui.set_transport_busy(transport, false);
                this.sync_remote_busy();
                match res {
                    Ok((status, inv)) => {
                        this.remote_status = Some(status);
                        this.set_remote_invite(transport, inv, cx);
                        this.remote_notice = Some((ready_msg.into(), false));
                    }
                    Err(err) => {
                        this.remote_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn pair_remote_lan(&mut self, cx: &mut Context<Self>) {
        self.run_pair_op(
            RemoteTransportTab::Lan,
            "LAN QR pairing code ready.",
            |app| backend::remote_lan_pair(&app),
            cx,
        );
    }

    pub(crate) fn pair_remote_tailscale(&mut self, cx: &mut Context<Self>) {
        self.run_pair_op(
            RemoteTransportTab::Tailscale,
            "Tailscale QR pairing code ready.",
            |app| backend::remote_pair(&app),
            cx,
        );
    }

    pub(crate) fn pair_remote_tunnel(&mut self, cx: &mut Context<Self>) {
        self.run_pair_op(
            RemoteTransportTab::Tunnel,
            "Cloudflare Tunnel QR pairing code ready.",
            |app| backend::remote_tunnel_pair(&app),
            cx,
        );
    }

    pub(crate) fn approve_remote_device(
        &mut self,
        code: String,
        control: bool,
        cx: &mut Context<Self>,
    ) {
        if self.remote_ui.action_busy {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.remote_ui.action_busy = true;
        self.sync_remote_busy();
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = backend::remote_approve(&app, &code, control)
                .map(|()| backend::remote_status(&app));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.remote_ui.action_busy = false;
                this.sync_remote_busy();
                match res {
                    Ok(status) => {
                        this.clear_remote_invite();
                        this.remote_status = Some(status);
                        this.remote_notice = Some((
                            if control {
                                "Device approved with Full Control.".into()
                            } else {
                                "Device approved (View-Only).".into()
                            },
                            false,
                        ));
                    }
                    Err(err) => {
                        this.remote_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn cancel_remote_pairing(&mut self, cx: &mut Context<Self>) {
        self.clear_remote_invite();
        let Some(app) = self.app_handle() else {
            cx.notify();
            return;
        };
        self.remote_ui.action_busy = true;
        self.sync_remote_busy();
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            backend::remote_cancel_pairing(&app);
            let _ = tx.send(backend::remote_status(&app));
        });
        cx.spawn(async move |this, cx| {
            let Ok(status) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.remote_ui.action_busy = false;
                this.sync_remote_busy();
                this.remote_status = Some(status);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn revoke_remote_device(&mut self, id: String, cx: &mut Context<Self>) {
        if self.remote_ui.action_busy {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.remote_ui.action_busy = true;
        self.sync_remote_busy();
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let res = backend::remote_revoke(&app, &id).map(|()| backend::remote_status(&app));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.remote_ui.action_busy = false;
                this.sync_remote_busy();
                match res {
                    Ok(status) => {
                        this.remote_status = Some(status);
                        this.remote_notice = Some(("Revoked companion device.".into(), false));
                    }
                    Err(err) => {
                        this.remote_notice = Some((err, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Compact summary label for the status bar when any companion transport is active.
    pub(crate) fn remote_active_badge(&self) -> Option<String> {
        let s = self.remote_status.as_ref()?;
        let mut active = Vec::new();
        if s.enabled {
            active.push("Tailscale");
        }
        if s.lan_enabled {
            active.push("LAN");
        }
        if s.tunnel_enabled {
            active.push("Tunnel");
        }
        if s.usb.is_some() {
            active.push("USB");
        }
        if active.is_empty() {
            None
        } else {
            Some(format!("Remote: {}", active.join(" · ")))
        }
    }

    pub(crate) fn remote_access_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let status = self.remote_status.clone();
        let active_label = self
            .remote_active_badge()
            .unwrap_or_else(|| "All transports off".into());
        let selected = self.remote_ui.selected_transport;
        let probing = self.remote_ui.any_probe_busy();

        let mut root = v_flex().gap_5();

        // Dismissible status/error notice banner
        if let Some((msg, is_err)) = self.remote_notice.clone() {
            root = root.child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .radius_control()
                    .bg(c::surface())
                    .border_1()
                    .border_color(if is_err { c::red() } else { c::green() })
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_meta()
                            .text_color(if is_err { c::red() } else { c::green() })
                            .child(msg),
                    )
                    .child(
                        Button::new("remote-notice-dismiss")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.remote_notice = None;
                                cx.notify();
                            })),
                    ),
            );
        }

        // ─────────────────────────────────────────────────────────────────────
        // 1. Connect Phone & QR Hero Card
        // ─────────────────────────────────────────────────────────────────────
        let mut hero = v_flex()
            .radius_surface()
            .bg(c::surface())
            .border_1()
            .border_color(c::border())
            .overflow_hidden()
            .child(
                h_flex()
                    .px_4()
                    .py_3()
                    .gap_2()
                    .items_center()
                    .bg(c::panel())
                    .border_b_1()
                    .border_color(c::border())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_body()
                                            .font_semibold()
                                            .text_color(c::text())
                                            .child("Connect Phone & QR Pairing"),
                                    )
                                    .child(status_pill(
                                        active_label.clone(),
                                        if self.remote_active_badge().is_some() {
                                            c::green()
                                        } else {
                                            c::text_subtle()
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child("Scan a live QR code from your phone to monitor or control VelumCode sessions."),
                            ),
                    )
                    .when(self.remote_busy, |row| {
                        row.child(spinner("remote-probe-spin", c::accent()))
                    })
                    .child(
                        Button::new("remote-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label(if probing { "Checking…" } else { "Refresh" })
                            .disabled(
                                self.remote_ui.tailscale_busy
                                    && self.remote_ui.lan_busy
                                    && self.remote_ui.usb_busy,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_remote_status(cx);
                            })),
                    ),
            );

        // Transport Selector Pills
        let tabs = [
            RemoteTransportTab::Tailscale,
            RemoteTransportTab::Lan,
            RemoteTransportTab::Tunnel,
            RemoteTransportTab::Usb,
        ];
        let mut pills_row = h_flex().px_4().pt_3().pb_2().gap_1p5().flex_wrap();
        for tab in tabs {
            let is_selected = selected == tab;
            let dot_color = match (tab, status.as_ref()) {
                (RemoteTransportTab::Tailscale, Some(s)) if s.enabled => c::green(),
                (RemoteTransportTab::Tailscale, Some(s)) if s.tailscale.connected => c::accent(),
                (RemoteTransportTab::Lan, Some(s)) if s.lan_enabled => c::green(),
                (RemoteTransportTab::Lan, Some(s)) if s.lan.available => c::text_muted(),
                (RemoteTransportTab::Tunnel, Some(s)) if s.tunnel_enabled => c::green(),
                (RemoteTransportTab::Tunnel, Some(s)) if s.tunnel.installed || cfg!(windows) => {
                    c::text_muted()
                }
                (RemoteTransportTab::Usb, Some(s)) if s.usb.is_some() => c::green(),
                (RemoteTransportTab::Usb, _) if !self.remote_usb_devices.is_empty() => c::accent(),
                _ => c::text_subtle(),
            };
            pills_row = pills_row.child(
                h_flex()
                    .id(("remote-tab", tab as usize))
                    .px_2p5()
                    .py_1()
                    .gap_1p5()
                    .rounded_full()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if is_selected { c::accent() } else { c::border() })
                    .bg(if is_selected {
                        c::accent().opacity(0.14)
                    } else {
                        c::bg()
                    })
                    .hover(|s| s.border_color(c::accent().opacity(0.7)))
                    .items_center()
                    .child(div().size(px(6.)).rounded_full().bg(dot_color))
                    .child(
                        div()
                            .text_meta()
                            .font_medium()
                            .text_color(if is_selected {
                                c::text()
                            } else {
                                c::text_muted()
                            })
                            .child(tab.pill_label()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remote_ui.selected_transport = tab;
                        cx.notify();
                    })),
            );
        }
        hero = hero.child(pills_row);

        // Selected Transport Hero Content
        let mut hero_body = v_flex().px_4().pb_4().pt_1().gap_3();

        if let Some(s) = status.as_ref() {
            match selected {
                RemoteTransportTab::Tailscale => {
                    let ts = &s.tailscale;
                    let ts_busy = self.remote_ui.tailscale_busy;

                    // Live Tailscale Diagnostics Strip
                    let mut diag_row = h_flex().gap_1p5().flex_wrap().items_center();
                    diag_row = diag_row
                        .child(diag_chip(
                            "Installed",
                            if ts.installed { "Yes" } else { "Missing" },
                            if ts.installed { c::green() } else { c::yellow() },
                            ts.installed,
                        ))
                        .child(diag_chip(
                            "Signed In",
                            if ts.connected {
                                "Connected"
                            } else if ts.auth_url.is_some() {
                                "Needs login"
                            } else {
                                "Disconnected"
                            },
                            if ts.connected { c::green() } else { c::yellow() },
                            ts.connected,
                        ))
                        .child(diag_chip(
                            "Tailnet IP",
                            match (&ts.ip, &ts.tailnet) {
                                (Some(ip), Some(net)) => format!("{ip} ({net})"),
                                (Some(ip), None) => ip.clone(),
                                (None, Some(net)) => net.clone(),
                                (None, None) => "Not assigned".into(),
                            },
                            if ts.ip.is_some() {
                                c::green()
                            } else {
                                c::text_subtle()
                            },
                            ts.ip.is_some(),
                        ))
                        .child(diag_chip(
                            "MagicDNS",
                            ts.hostname
                                .clone()
                                .unwrap_or_else(|| "Not enabled".into()),
                            if ts.hostname.is_some() {
                                c::green()
                            } else {
                                c::yellow()
                            },
                            ts.hostname.is_some(),
                        ))
                        .child(diag_chip(
                            "HTTPS Certs",
                            if ts.https_enabled {
                                "Enabled"
                            } else {
                                "Disabled"
                            },
                            if ts.https_enabled {
                                c::green()
                            } else {
                                c::yellow()
                            },
                            ts.https_enabled,
                        ));

                    hero_body = hero_body.child(diag_row);

                    // Direct remediation links when Tailscale needs installation, sign-in, or HTTPS certs
                    let needs_remediation =
                        !ts.installed || ts.auth_url.is_some() || (ts.connected && !ts.https_enabled);
                    if needs_remediation {
                        let auth_url = ts.auth_url.clone();
                        let mut links = h_flex().gap_2().flex_wrap().items_center();
                        if !ts.installed {
                            links = links.child(
                                Button::new("ts-install-link")
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .label("Install Tailscale")
                                    .on_click(|_, _, _| {
                                        crate::workspace::open_external_url(TAILSCALE_DOWNLOAD_URL);
                                    }),
                            );
                        }
                        if let Some(url) = auth_url {
                            links = links.child(
                                Button::new("ts-signin-link")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .label("Sign In to Tailscale")
                                    .on_click(move |_, _, _| {
                                        crate::workspace::open_external_url(&url);
                                    }),
                            );
                        }
                        if ts.connected && !ts.https_enabled {
                            links = links.child(
                                Button::new("ts-enable-https-link")
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .label("Enable HTTPS in Tailscale Admin")
                                    .on_click(|_, _, _| {
                                        crate::workspace::open_external_url(TAILSCALE_ADMIN_DNS_URL);
                                    }),
                            );
                        }
                        hero_body = hero_body.child(links);
                    }

                    // Primary 1-Click Tailscale Connect & Generate QR CTA
                    let mut cta_row = h_flex().gap_2().flex_wrap().items_center();
                    cta_row = cta_row.child(
                        Button::new("remote-ts-quick-connect")
                            .primary()
                            .small()
                            .disabled(ts_busy)
                            .icon(if ts_busy {
                                IconName::LoaderCircle
                            } else {
                                IconName::Play
                            })
                            .label(if ts_busy {
                                "Connecting Tailscale…"
                            } else if s.enabled {
                                "Generate Tailscale QR"
                            } else {
                                "Connect via Tailscale & Generate QR"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.quick_connect_remote(RemoteTransportTab::Tailscale, cx);
                            })),
                    );
                    if s.enabled {
                        cta_row = cta_row.child(
                            Button::new("remote-ts-hero-disable")
                                .ghost()
                                .small()
                                .disabled(ts_busy)
                                .label("Disable Tailscale")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_remote_tailscale(false, cx);
                                })),
                        );
                    }
                    if let Some(url) = s.url.clone() {
                        cta_row = cta_row.child(
                            div()
                                .text_meta()
                                .font_family(MONO)
                                .text_color(c::green())
                                .truncate()
                                .child(url),
                        );
                    }
                    hero_body = hero_body.child(cta_row);

                    if let Some(err) = s.error.clone() {
                        hero_body = hero_body.child(
                            div().text_meta().text_color(c::red()).child(err),
                        );
                    } else if !s.enabled {
                        hero_body = hero_body.child(
                            div()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child(ts.message.clone()),
                        );
                    }
                }
                RemoteTransportTab::Lan => {
                    let lan_busy = self.remote_ui.lan_busy;
                    let mut cta_row = h_flex().gap_2().flex_wrap().items_center();
                    cta_row = cta_row
                        .child(
                            Button::new("remote-lan-quick-connect")
                                .primary()
                                .small()
                                .disabled(lan_busy)
                                .icon(if lan_busy {
                                    IconName::LoaderCircle
                                } else {
                                    IconName::Play
                                })
                                .label(if lan_busy {
                                    "Starting LAN…"
                                } else if s.lan_enabled {
                                    "Generate LAN QR"
                                } else {
                                    "Connect via LAN & Generate QR"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.quick_connect_remote(RemoteTransportTab::Lan, cx);
                                })),
                        )
                        .when(s.lan_enabled, |row| {
                            row.child(
                                Button::new("remote-lan-hero-disable")
                                    .ghost()
                                    .small()
                                    .disabled(lan_busy)
                                    .label("Disable LAN")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_remote_lan(false, cx);
                                    })),
                            )
                        });
                    if let Some(url) = s.lan_url.clone() {
                        cta_row = cta_row.child(
                            div()
                                .text_meta()
                                .font_family(MONO)
                                .text_color(c::green())
                                .truncate()
                                .child(url),
                        );
                    }
                    hero_body = hero_body.child(cta_row).child(
                        div().text_meta().text_color(c::text_subtle()).child(
                            s.lan_error
                                .clone()
                                .unwrap_or_else(|| {
                                    format!(
                                        "{} Unencrypted local Wi-Fi is restricted to View-Only (8-hour session).",
                                        s.lan.message
                                    )
                                }),
                        ),
                    );
                }
                RemoteTransportTab::Tunnel => {
                    let tun_busy = self.remote_ui.tunnel_busy;
                    let mut cta_row = h_flex().gap_2().flex_wrap().items_center();
                    cta_row = cta_row
                        .child(
                            Button::new("remote-tun-quick-connect")
                                .primary()
                                .small()
                                .disabled(tun_busy)
                                .icon(if tun_busy {
                                    IconName::LoaderCircle
                                } else {
                                    IconName::Globe
                                })
                                .label(if tun_busy {
                                    "Starting Tunnel…"
                                } else if s.tunnel_enabled {
                                    "Generate Tunnel QR"
                                } else {
                                    "Connect via Tunnel & Generate QR"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.quick_connect_remote(RemoteTransportTab::Tunnel, cx);
                                })),
                        )
                        .when(s.tunnel_enabled, |row| {
                            row.child(
                                Button::new("remote-tun-hero-disable")
                                    .ghost()
                                    .small()
                                    .disabled(tun_busy)
                                    .label("Disable Tunnel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_remote_tunnel(false, cx);
                                    })),
                            )
                        });
                    if let Some(url) = s.tunnel_url.clone() {
                        cta_row = cta_row.child(
                            div()
                                .text_meta()
                                .font_family(MONO)
                                .text_color(c::green())
                                .truncate()
                                .child(url),
                        );
                    }
                    hero_body = hero_body.child(cta_row).child(
                        div().text_meta().text_color(c::text_subtle()).child(
                            s.tunnel_error
                                .clone()
                                .unwrap_or_else(|| s.tunnel.message.clone()),
                        ),
                    );
                }
                RemoteTransportTab::Usb => {
                    let usb_busy = self.remote_ui.usb_busy;
                    if let Some(dev) = s.usb.clone() {
                        hero_body = hero_body.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_label()
                                        .text_color(c::green())
                                        .child(format!(
                                            "Connected via USB: {} ({})",
                                            dev.name, dev.serial
                                        )),
                                )
                                .child(
                                    Button::new("remote-usb-hero-disconnect")
                                        .ghost()
                                        .small()
                                        .disabled(usb_busy)
                                        .label("Disconnect USB")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.disconnect_remote_usb(cx);
                                        })),
                                ),
                        );
                    } else if self.remote_usb_devices.is_empty() {
                        hero_body = hero_body.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_meta()
                                        .text_color(c::text_subtle())
                                        .child("No Android USB devices detected via ADB. Plug in a phone with USB debugging enabled and click Refresh."),
                                )
                                .child(
                                    Button::new("remote-usb-scan")
                                        .ghost()
                                        .xsmall()
                                        .disabled(usb_busy)
                                        .icon(IconName::RefreshCw)
                                        .label(if usb_busy { "Scanning…" } else { "Scan USB" })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_remote_status(cx);
                                        })),
                                ),
                        );
                    } else {
                        let mut list = v_flex().gap_1p5();
                        for (ix, dev) in self.remote_usb_devices.iter().enumerate() {
                            let serial = dev.serial.clone();
                            list = list.child(
                                h_flex()
                                    .id(("remote-usb-hero-dev", ix))
                                    .px_2p5()
                                    .py_1p5()
                                    .gap_2()
                                    .radius_control()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::border())
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_meta()
                                            .text_color(c::text())
                                            .child(format!(
                                                "{} ({}){}",
                                                dev.name,
                                                dev.serial,
                                                if dev.authorized {
                                                    ""
                                                } else {
                                                    " · unauthorized (accept prompt on phone)"
                                                }
                                            )),
                                    )
                                    .child(
                                        Button::new(("remote-usb-hero-conn", ix))
                                            .primary()
                                            .xsmall()
                                            .disabled(usb_busy || !dev.authorized)
                                            .label("Connect USB")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.connect_remote_usb(serial.clone(), cx);
                                            })),
                                    ),
                            );
                        }
                        hero_body = hero_body.child(list);
                    }
                }
            }
        } else {
            hero_body = hero_body.child(
                div()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child("Checking Tailscale, LAN, Cloudflare Tunnel, and Android USB transports…"),
            );
        }

        // Pending Device Approval OR Active QR Pairing Card (right inside Hero Card)
        let pending = status.as_ref().and_then(|s| s.pending.clone());
        if let Some(pending) = pending {
            let code_view = pending.code.clone();
            let code_ctrl = pending.code.clone();
            let is_lan = pending.lan;
            let action_busy = self.remote_ui.action_busy;
            hero_body = hero_body.child(
                v_flex()
                    .p_3p5()
                    .gap_2p5()
                    .radius_surface()
                    .bg(c::bg())
                    .border_1()
                    .border_color(c::yellow())
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .small()
                                    .text_color(c::yellow()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_body()
                                    .font_semibold()
                                    .text_color(c::yellow())
                                    .child(format!(
                                        "Incoming pairing request from \"{}\"",
                                        pending.name
                                    )),
                            )
                            .child(
                                div()
                                    .px_2p5()
                                    .py_1()
                                    .radius_control()
                                    .bg(c::surface())
                                    .border_1()
                                    .border_color(c::yellow())
                                    .font_family(MONO)
                                    .text_size(px(18.))
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(format_pairing_code(&pending.code)),
                            ),
                    )
                    .child(
                        div()
                            .text_meta()
                            .text_color(c::text_subtle())
                            .child(if is_lan {
                                "Local Wi-Fi (LAN) uses unencrypted HTTP and is restricted to View-Only with an 8-hour session. Use Tailscale, Cloudflare Tunnel, or USB for Full Control."
                            } else {
                                "Verify that the 6-digit code matches the code shown on your phone before approving."
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .when(!is_lan, |row| {
                                row.child(
                                    Button::new("remote-approve-control")
                                        .primary()
                                        .small()
                                        .disabled(action_busy)
                                        .icon(IconName::Check)
                                        .label("Approve Full Control")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.approve_remote_device(
                                                code_ctrl.clone(),
                                                true,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .child(
                                Button::new("remote-approve-view")
                                    .small()
                                    .disabled(action_busy)
                                    .when(is_lan, |b| b.primary())
                                    .label("Approve View-Only")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.approve_remote_device(code_view.clone(), false, cx);
                                    })),
                            )
                            .child(
                                Button::new("remote-approve-reject")
                                    .ghost()
                                    .small()
                                    .disabled(action_busy)
                                    .label("Reject")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_remote_pairing(cx);
                                    })),
                            ),
                    ),
            );
        } else if let Some(inv) = self.remote_invite.clone() {
            let invite_transport = self
                .remote_ui
                .invite_transport
                .unwrap_or(RemoteTransportTab::Tailscale);
            let remaining = inv.expires_at.saturating_sub(now_unix_secs());
            let expired = remaining == 0;
            let regen_busy = self.remote_ui.is_transport_busy(invite_transport);
            let copy_code = inv.code.clone();
            let copy_url = inv.url.clone();
            let open_url = inv.url.clone();
            let modules = self
                .remote_ui
                .invite_qr_modules
                .clone()
                .unwrap_or_else(|| Arc::new(inv.qr_modules.clone()));

            let qr_visual: AnyElement = if expired {
                v_flex()
                    .size(px(QR_DISPLAY_PX))
                    .flex_none()
                    .rounded(px(12.))
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::red().opacity(0.5))
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_3()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(24.))
                            .text_color(c::red()),
                    )
                    .child(
                        div()
                            .text_label()
                            .font_semibold()
                            .text_color(c::red())
                            .child("QR expired"),
                    )
                    .child(
                        Button::new("remote-qr-expired-regen")
                            .primary()
                            .xsmall()
                            .disabled(regen_busy)
                            .icon(IconName::RotateCw)
                            .label("Regenerate")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.quick_connect_remote(invite_transport, cx);
                            })),
                    )
                    .into_any_element()
            } else {
                qr_code_element(inv.qr_size, modules, QR_DISPLAY_PX)
            };

            let countdown_color = if expired {
                c::red()
            } else if remaining <= 30 {
                c::yellow()
            } else {
                c::green()
            };
            let countdown_text = if expired {
                "QR expired — Regenerate".to_owned()
            } else {
                format!("Expires in {}", format_countdown(remaining))
            };

            hero_body = hero_body.child(
                h_flex()
                    .p_3p5()
                    .gap_4()
                    .flex_wrap()
                    .items_start()
                    .radius_surface()
                    .bg(c::bg())
                    .border_1()
                    .border_color(if expired { c::red().opacity(0.6) } else { c::accent() })
                    .child(qr_visual)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(240.))
                            .gap_2p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .text_caption()
                                            .font_semibold()
                                            .text_color(c::accent())
                                            .child(invite_transport.pairing_badge()),
                                    )
                                    .child(status_pill(countdown_text, countdown_color)),
                            )
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(c::text_subtle())
                                            .child("VERIFICATION CODE"),
                                    )
                                    .child(
                                        div()
                                            .px_3()
                                            .py_1p5()
                                            .radius_control()
                                            .bg(c::surface())
                                            .border_1()
                                            .border_color(c::border())
                                            .font_family(MONO)
                                            .text_size(px(26.))
                                            .font_semibold()
                                            .text_color(if expired {
                                                c::text_subtle()
                                            } else {
                                                c::text()
                                            })
                                            .child(format_pairing_code(&inv.code)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(if expired {
                                        "This pairing code has expired. Generate a fresh QR code to pair your phone."
                                    } else {
                                        "Point your phone camera at the QR code. Once scanned, an approval banner will appear here."
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .flex_wrap()
                                    .child(
                                        Button::new("remote-qr-regenerate")
                                            .xsmall()
                                            .when(expired, |b| b.primary())
                                            .disabled(regen_busy)
                                            .icon(IconName::RotateCw)
                                            .label("Regenerate QR")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.quick_connect_remote(invite_transport, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("remote-copy-url")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Copy)
                                            .label("Copy Link")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_url.clone(),
                                                ));
                                                this.remote_notice = Some((
                                                    "Copied pairing link.".into(),
                                                    false,
                                                ));
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("remote-copy-code")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Copy)
                                            .label("Copy Code")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_code.clone(),
                                                ));
                                                this.remote_notice = Some((
                                                    "Copied verification code.".into(),
                                                    false,
                                                ));
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("remote-open-url")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ExternalLink)
                                            .label("Open")
                                            .on_click(move |_, _, _| {
                                                crate::workspace::open_external_url(&open_url);
                                            }),
                                    )
                                    .child(
                                        Button::new("remote-invite-cancel")
                                            .ghost()
                                            .xsmall()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cancel_remote_pairing(cx);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .font_family(MONO)
                                    .text_color(c::text_muted())
                                    .truncate()
                                    .child(inv.url),
                            ),
                    ),
            );
        }

        hero = hero.child(hero_body);
        root = root.child(hero);

        // ─────────────────────────────────────────────────────────────────────
        // 2. All Companion Transports Quick Management Card
        // ─────────────────────────────────────────────────────────────────────
        if let Some(s) = status {
            let mut transports_card = v_flex()
                .radius_surface()
                .bg(c::surface())
                .border_1()
                .border_color(c::border())
                .overflow_hidden()
                .child(
                    h_flex()
                        .px_3p5()
                        .py_2p5()
                        .gap_2()
                        .items_center()
                        .bg(c::panel())
                        .border_b_1()
                        .border_color(c::border())
                        .child(
                            div()
                                .flex_1()
                                .text_label()
                                .font_semibold()
                                .text_color(c::text())
                                .child("Companion Transports"),
                        )
                        .child(
                            div()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child(active_label),
                        ),
                );

            // 1. Tailscale Private Mesh (Recommended)
            let ts_enabled = s.enabled;
            let ts_busy = self.remote_ui.tailscale_busy;
            let ts_badge = if ts_enabled {
                ("Active", c::green())
            } else if s.tailscale.connected {
                ("Connected", c::accent())
            } else if s.tailscale.installed {
                ("Needs Sign-In", c::yellow())
            } else {
                ("Not installed", c::text_subtle())
            };
            transports_card = transports_card.child(
                v_flex()
                    .px_3p5()
                    .py_2p5()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_label()
                                    .font_medium()
                                    .text_color(c::text())
                                    .child("Tailscale Private Mesh (Recommended · Full Control)"),
                            )
                            .child(status_pill(ts_badge.0, ts_badge.1))
                            .child(div().flex_1())
                            .when(ts_enabled, |r| {
                                r.child(
                                    Button::new("remote-ts-pair")
                                        .primary()
                                        .xsmall()
                                        .disabled(ts_busy)
                                        .label("Show QR")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pair_remote_tailscale(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("remote-ts-toggle")
                                    .ghost()
                                    .xsmall()
                                    .disabled(ts_busy)
                                    .label(if ts_busy {
                                        "Working…"
                                    } else if ts_enabled {
                                        "Disable"
                                    } else {
                                        "Enable"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_remote_tailscale(!ts_enabled, cx);
                                    })),
                            ),
                    )
                    .child(
                        div().text_meta().text_color(c::text_subtle()).child(
                            s.url
                                .clone()
                                .or_else(|| s.error.clone())
                                .unwrap_or_else(|| s.tailscale.message.clone()),
                        ),
                    ),
            );

            // 2. Local Wi-Fi (LAN)
            let lan_enabled = s.lan_enabled;
            let lan_busy = self.remote_ui.lan_busy;
            let lan_badge = if lan_enabled {
                ("Active", c::green())
            } else if s.lan.available {
                ("Ready", c::text_muted())
            } else {
                ("Unavailable", c::yellow())
            };
            transports_card = transports_card.child(
                v_flex()
                    .px_3p5()
                    .py_2p5()
                    .gap_1()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_label()
                                    .font_medium()
                                    .text_color(c::text())
                                    .child("Local Wi-Fi (LAN · View-Only, 8h)"),
                            )
                            .child(status_pill(lan_badge.0, lan_badge.1))
                            .child(div().flex_1())
                            .when(lan_enabled, |r| {
                                r.child(
                                    Button::new("remote-lan-pair")
                                        .primary()
                                        .xsmall()
                                        .disabled(lan_busy)
                                        .label("Show QR")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pair_remote_lan(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("remote-lan-toggle")
                                    .ghost()
                                    .xsmall()
                                    .disabled(lan_busy)
                                    .label(if lan_busy {
                                        "Working…"
                                    } else if lan_enabled {
                                        "Disable"
                                    } else {
                                        "Enable"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_remote_lan(!lan_enabled, cx);
                                    })),
                            ),
                    )
                    .child(
                        div().text_meta().text_color(c::text_subtle()).child(
                            s.lan_url
                                .clone()
                                .or_else(|| s.lan_error.clone())
                                .unwrap_or_else(|| s.lan.message.clone()),
                        ),
                    ),
            );

            // 3. Cloudflare Tunnel (Anywhere)
            let tun_enabled = s.tunnel_enabled;
            let tun_busy = self.remote_ui.tunnel_busy;
            let tun_badge = if tun_enabled {
                ("Active", c::green())
            } else if s.tunnel.installed {
                ("Ready", c::text_muted())
            } else if cfg!(windows) {
                ("Auto-install", c::accent())
            } else {
                ("cloudflared not found", c::text_subtle())
            };
            transports_card = transports_card.child(
                v_flex()
                    .px_3p5()
                    .py_2p5()
                    .gap_1()
                    .border_t_1()
                    .border_color(c::border())
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_label()
                                    .font_medium()
                                    .text_color(c::text())
                                    .child("Cloudflare Tunnel (Anywhere)"),
                            )
                            .child(status_pill(tun_badge.0, tun_badge.1))
                            .child(div().flex_1())
                            .when(tun_enabled, |r| {
                                r.child(
                                    Button::new("remote-tun-pair")
                                        .primary()
                                        .xsmall()
                                        .disabled(tun_busy)
                                        .label("Show QR")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pair_remote_tunnel(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("remote-tun-toggle")
                                    .ghost()
                                    .xsmall()
                                    .disabled(tun_busy)
                                    .label(if tun_busy {
                                        "Working…"
                                    } else if tun_enabled {
                                        "Disable"
                                    } else {
                                        "Enable"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_remote_tunnel(!tun_enabled, cx);
                                    })),
                            ),
                    )
                    .child(
                        div().text_meta().text_color(c::text_subtle()).child(
                            s.tunnel_url
                                .clone()
                                .or_else(|| s.tunnel_error.clone())
                                .unwrap_or_else(|| s.tunnel.message.clone()),
                        ),
                    ),
            );

            // 4. Android USB (ADB)
            let usb_active = s.usb.clone();
            let usb_busy = self.remote_ui.usb_busy;
            let mut usb_row = v_flex()
                .px_3p5()
                .py_2p5()
                .gap_1p5()
                .border_t_1()
                .border_color(c::border())
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .text_label()
                                .font_medium()
                                .text_color(c::text())
                                .child("Android USB (ADB)"),
                        )
                        .child(status_pill(
                            if usb_active.is_some() {
                                "Active"
                            } else if usb_busy {
                                "Scanning…"
                            } else if !self.remote_usb_devices.is_empty() {
                                "Device Ready"
                            } else {
                                "Idle"
                            },
                            if usb_active.is_some() {
                                c::green()
                            } else if !self.remote_usb_devices.is_empty() {
                                c::accent()
                            } else {
                                c::text_subtle()
                            },
                        ))
                        .child(div().flex_1())
                        .when(usb_active.is_some(), |r| {
                            r.child(
                                Button::new("remote-usb-disconnect")
                                    .ghost()
                                    .xsmall()
                                    .disabled(usb_busy)
                                    .label("Disconnect USB")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.disconnect_remote_usb(cx);
                                    })),
                            )
                        }),
                );
            if let Some(dev) = usb_active {
                usb_row = usb_row.child(
                    div()
                        .text_meta()
                        .text_color(c::green())
                        .child(format!("Connected: {} ({})", dev.name, dev.serial)),
                );
            } else if self.remote_usb_devices.is_empty() {
                usb_row = usb_row.child(
                    div()
                        .text_meta()
                        .text_color(c::text_subtle())
                        .child("No Android USB devices detected via ADB. Plug in a device with USB debugging enabled and click Refresh."),
                );
            } else {
                usb_row = usb_row.children(self.remote_usb_devices.iter().enumerate().map(
                    |(ix, dev)| {
                        let serial = dev.serial.clone();
                        h_flex()
                            .id(("remote-usb-dev", ix))
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_meta()
                                    .text_color(c::text_muted())
                                    .child(format!(
                                        "{} ({}){}",
                                        dev.name,
                                        dev.serial,
                                        if dev.authorized {
                                            ""
                                        } else {
                                            " · unauthorized"
                                        }
                                    )),
                            )
                            .child(
                                Button::new(("remote-usb-conn", ix))
                                    .primary()
                                    .xsmall()
                                    .disabled(usb_busy || !dev.authorized)
                                    .label("Connect USB")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.connect_remote_usb(serial.clone(), cx);
                                    })),
                            )
                    },
                ));
            }
            transports_card = transports_card.child(usb_row);
            root = root.child(transports_card);

            // ─────────────────────────────────────────────────────────────────
            // 3. Paired Devices Card
            // ─────────────────────────────────────────────────────────────────
            if !s.devices.is_empty() {
                let action_busy = self.remote_ui.action_busy;
                root = root.child(
                    v_flex()
                        .radius_surface()
                        .bg(c::surface())
                        .border_1()
                        .border_color(c::border())
                        .overflow_hidden()
                        .child(
                            div()
                                .px_3p5()
                                .py_2p5()
                                .bg(c::panel())
                                .border_b_1()
                                .border_color(c::border())
                                .child(
                                    div()
                                        .text_label()
                                        .font_semibold()
                                        .text_color(c::text())
                                        .child(format!("Paired Devices ({})", s.devices.len())),
                                ),
                        )
                        .children(s.devices.into_iter().enumerate().map(|(ix, dev)| {
                            let id = dev.id.clone();
                            let transport = if dev.usb {
                                "USB"
                            } else if dev.lan {
                                "LAN"
                            } else if dev.tunnel {
                                "Tunnel"
                            } else {
                                "Tailscale"
                            };
                            let role = if dev.control {
                                "Full Control"
                            } else {
                                "View-Only"
                            };
                            let mut row = h_flex()
                                .id(("remote-dev", ix))
                                .px_3p5()
                                .py_2p5()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_label()
                                        .font_medium()
                                        .text_color(c::text())
                                        .child(dev.name),
                                )
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(c::bg())
                                        .border_1()
                                        .border_color(c::border())
                                        .text_caption()
                                        .text_color(c::text_muted())
                                        .child(format!("{transport} · {role}")),
                                )
                                .child(
                                    Button::new(("remote-dev-revoke", ix))
                                        .ghost()
                                        .xsmall()
                                        .disabled(action_busy)
                                        .label("Revoke")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.revoke_remote_device(id.clone(), cx);
                                        })),
                                );
                            if ix > 0 {
                                row = row.border_t_1().border_color(c::border());
                            }
                            row
                        })),
                );
            }
        }

        root.into_any_element()
    }
}
