//! Remote & Mobile Companion Access (LAN Wi-Fi, Tailscale, Cloudflare Tunnel & USB):
//! live transport toggles, pairing invitations (URL + verification code), pending device
//! approval (View-Only / Full Control), and paired device revocation inside Settings.
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Disableable as _, IconName, Sizable as _, StyledExt as _,
};

use crate::backend;
use crate::ui::UiStyled as _;
use crate::{palette as c, Workspace, MONO};

impl Workspace {
    /// Fast in-memory snapshot refresh (triggered on `remote-status` events).
    pub(crate) fn sync_remote_snapshot(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = self.app_handle() {
            self.remote_status = Some(backend::remote_status(&app));
            cx.notify();
        }
    }

    /// Full background scan of LAN, Tailscale, Tunnel, and USB ADB companion transports.
    pub(crate) fn refresh_remote_status(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        if self.remote_busy {
            return;
        }
        self.remote_busy = true;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = backend::remote_lan_check(&app);
            let status = backend::remote_check_tailscale(&app);
            let usb_devices = backend::remote_usb_devices().unwrap_or_default();
            let _ = tx.send((status, usb_devices));
        });
        cx.spawn(async move |this, cx| {
            let Ok((status, usb_devices)) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.remote_busy = false;
                this.remote_status = Some(status);
                this.remote_usb_devices = usb_devices;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_remote_lan(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.run_remote_status_op(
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
        self.run_remote_status_op(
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
        self.run_remote_status_op(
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
        self.run_remote_status_op(
            "Connecting Android USB companion…",
            move |app| backend::remote_usb_connect(&app, &serial),
            cx,
        );
    }

    pub(crate) fn disconnect_remote_usb(&mut self, cx: &mut Context<Self>) {
        self.run_remote_status_op(
            "Disconnecting USB companion…",
            move |app| Ok(backend::remote_usb_disconnect(&app)),
            cx,
        );
    }

    fn run_remote_status_op(
        &mut self,
        pending_msg: &'static str,
        op: impl FnOnce(backend::AppHandle) -> Result<backend::RemoteStatus, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.remote_busy {
            return;
        }
        let Some(app) = self.app_handle() else {
            return;
        };
        self.remote_busy = true;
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
                this.remote_busy = false;
                match res {
                    Ok(status) => {
                        this.remote_status = Some(status);
                        this.remote_notice = None;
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
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::remote_lan_pair(&app) {
            Ok(inv) => {
                self.remote_invite = Some(inv);
                self.remote_notice = Some(("LAN pairing code ready.".into(), false));
            }
            Err(err) => self.remote_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn pair_remote_tailscale(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::remote_pair(&app) {
            Ok(inv) => {
                self.remote_invite = Some(inv);
                self.remote_notice = Some(("Tailscale pairing code ready.".into(), false));
            }
            Err(err) => self.remote_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn pair_remote_tunnel(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::remote_tunnel_pair(&app) {
            Ok(inv) => {
                self.remote_invite = Some(inv);
                self.remote_notice = Some(("Tunnel pairing code ready.".into(), false));
            }
            Err(err) => self.remote_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn approve_remote_device(
        &mut self,
        code: String,
        control: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::remote_approve(&app, &code, control) {
            Ok(()) => {
                self.remote_invite = None;
                self.remote_status = Some(backend::remote_status(&app));
                self.remote_notice = Some((
                    if control {
                        "Device approved with Full Control.".into()
                    } else {
                        "Device approved (View-Only).".into()
                    },
                    false,
                ));
            }
            Err(err) => self.remote_notice = Some((err, true)),
        }
        cx.notify();
    }

    pub(crate) fn cancel_remote_pairing(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = self.app_handle() {
            backend::remote_cancel_pairing(&app);
            self.remote_status = Some(backend::remote_status(&app));
        }
        self.remote_invite = None;
        cx.notify();
    }

    pub(crate) fn revoke_remote_device(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(app) = self.app_handle() else {
            return;
        };
        match backend::remote_revoke(&app, &id) {
            Ok(()) => {
                self.remote_status = Some(backend::remote_status(&app));
                self.remote_notice = Some(("Revoked companion device.".into(), false));
            }
            Err(err) => self.remote_notice = Some((err, true)),
        }
        cx.notify();
    }

    /// Compact summary label for the status bar when any companion transport is active.
    pub(crate) fn remote_active_badge(&self) -> Option<String> {
        let s = self.remote_status.as_ref()?;
        let mut active = Vec::new();
        if s.lan_enabled {
            active.push("LAN");
        }
        if s.enabled {
            active.push("Tailscale");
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

        let mut root = v_flex().gap_5();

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

        // Pending pairing approval banner.
        if let Some(pending) = status.as_ref().and_then(|s| s.pending.clone()) {
            let code_view = pending.code.clone();
            let code_ctrl = pending.code.clone();
            let is_lan = pending.lan;
            root = root.child(
                v_flex()
                    .p_3p5()
                    .gap_2p5()
                    .radius_surface()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::yellow())
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_label()
                                    .font_semibold()
                                    .text_color(c::yellow())
                                    .child(format!(
                                        "Incoming pairing request from \"{}\"",
                                        pending.name
                                    )),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(c::bg())
                                    .font_family(MONO)
                                    .text_body()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(pending.code),
                            ),
                    )
                    .when(is_lan, |col| {
                        col.child(
                            div()
                                .text_meta()
                                .text_color(c::text_subtle())
                                .child("Local Wi-Fi (LAN) uses unencrypted HTTP and is restricted to View-Only with an 8-hour session. Use Tailscale, Cloudflare Tunnel, or USB for Full Control."),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_1p5()
                            .flex_wrap()
                            .child(
                                Button::new("remote-approve-view")
                                    .xsmall()
                                    .when(is_lan, |b| b.primary())
                                    .label("Approve View-Only")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.approve_remote_device(code_view.clone(), false, cx);
                                    })),
                            )
                            .when(!is_lan, |row| {
                                row.child(
                                    Button::new("remote-approve-control")
                                        .primary()
                                        .xsmall()
                                        .label("Approve Full Control")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.approve_remote_device(code_ctrl.clone(), true, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("remote-approve-reject")
                                    .ghost()
                                    .xsmall()
                                    .label("Reject")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_remote_pairing(cx);
                                    })),
                            ),
                    ),
            );
        }

        // Active invitation code & URL card.
        if let Some(inv) = self.remote_invite.clone() {
            let copy_code = inv.code.clone();
            let copy_url = inv.url.clone();
            let open_url = inv.url.clone();
            root = root.child(
                v_flex()
                    .p_3p5()
                    .gap_2()
                    .radius_surface()
                    .bg(c::surface())
                    .border_1()
                    .border_color(c::accent())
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
                                    .child("PAIRING INVITATION"),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::accent())
                                    .font_family(MONO)
                                    .text_body()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child(inv.code),
                            )
                            .child(
                                Button::new("remote-copy-code")
                                    .primary()
                                    .xsmall()
                                    .icon(IconName::Copy)
                                    .label("Copy Code")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_code.clone(),
                                        ));
                                        this.remote_notice =
                                            Some(("Copied pairing code.".into(), false));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("remote-copy-url")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Copy)
                                    .label("Copy URL")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_url.clone(),
                                        ));
                                        this.remote_notice =
                                            Some(("Copied pairing URL.".into(), false));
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
                            .text_meta()
                            .font_family(MONO)
                            .text_color(c::text_muted())
                            .truncate()
                            .child(inv.url),
                    ),
            );
        }

        // Grouped Companion Transports card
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
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_label()
                                    .font_semibold()
                                    .text_color(c::text())
                                    .child("Companion Transports"),
                            )
                            .child(
                                div()
                                    .text_meta()
                                    .text_color(c::text_subtle())
                                    .child(format!("Status: {active_label}")),
                            ),
                    )
                    .child(
                        Button::new("remote-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label(if self.remote_busy {
                                "Checking…"
                            } else {
                                "Refresh"
                            })
                            .disabled(self.remote_busy)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_remote_status(cx))),
                    ),
            );

        if let Some(s) = status {
            // 1. Local Wi-Fi (LAN)
            let lan_enabled = s.lan_enabled;
            let lan_url = s.lan_url.clone();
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
                            .child(
                                h_flex()
                                    .px_2()
                                    .py_0p5()
                                    .gap_1()
                                    .rounded_full()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::border())
                                    .items_center()
                                    .child(div().size(px(6.)).rounded_full().bg(lan_badge.1))
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(lan_badge.1)
                                            .child(lan_badge.0),
                                    ),
                            )
                            .child(div().flex_1())
                            .when(lan_enabled, |r| {
                                r.child(
                                    Button::new("remote-lan-pair")
                                        .primary()
                                        .xsmall()
                                        .label("Pair Device")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pair_remote_lan(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("remote-lan-toggle")
                                    .ghost()
                                    .xsmall()
                                    .disabled(self.remote_busy)
                                    .label(if lan_enabled { "Disable" } else { "Enable" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_remote_lan(!lan_enabled, cx);
                                    })),
                            ),
                    )
                    .child(
                        div().text_meta().text_color(c::text_subtle()).child(
                            lan_url
                                .or(s.lan_error)
                                .unwrap_or_else(|| s.lan.message.clone()),
                        ),
                    ),
            );

            // 2. Tailscale Mesh
            let ts_enabled = s.enabled;
            let ts_url = s.url.clone();
            let ts_badge = if ts_enabled {
                ("Active", c::green())
            } else if s.tailscale.connected {
                ("Connected", c::accent())
            } else if s.tailscale.installed {
                ("Installed", c::yellow())
            } else {
                ("Not installed", c::text_subtle())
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
                                    .child("Tailscale Private Mesh"),
                            )
                            .child(
                                h_flex()
                                    .px_2()
                                    .py_0p5()
                                    .gap_1()
                                    .rounded_full()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::border())
                                    .items_center()
                                    .child(div().size(px(6.)).rounded_full().bg(ts_badge.1))
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(ts_badge.1)
                                            .child(ts_badge.0),
                                    ),
                            )
                            .child(div().flex_1())
                            .when(ts_enabled, |r| {
                                r.child(
                                    Button::new("remote-ts-pair")
                                        .primary()
                                        .xsmall()
                                        .label("Pair Device")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pair_remote_tailscale(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("remote-ts-toggle")
                                    .ghost()
                                    .xsmall()
                                    .disabled(self.remote_busy)
                                    .label(if ts_enabled { "Disable" } else { "Enable" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_remote_tailscale(!ts_enabled, cx);
                                    })),
                            ),
                    )
                    .child(
                        div().text_meta().text_color(c::text_subtle()).child(
                            ts_url
                                .or(s.error)
                                .unwrap_or_else(|| s.tailscale.message.clone()),
                        ),
                    ),
            );

            // 3. Cloudflare Tunnel (Anywhere)
            let tun_enabled = s.tunnel_enabled;
            let tun_url = s.tunnel_url.clone();
            let tun_badge = if tun_enabled {
                ("Active", c::green())
            } else if s.tunnel.installed {
                ("Ready", c::text_muted())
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
                            .child(
                                h_flex()
                                    .px_2()
                                    .py_0p5()
                                    .gap_1()
                                    .rounded_full()
                                    .bg(c::bg())
                                    .border_1()
                                    .border_color(c::border())
                                    .items_center()
                                    .child(div().size(px(6.)).rounded_full().bg(tun_badge.1))
                                    .child(
                                        div()
                                            .text_caption()
                                            .text_color(tun_badge.1)
                                            .child(tun_badge.0),
                                    ),
                            )
                            .child(div().flex_1())
                            .when(tun_enabled, |r| {
                                r.child(
                                    Button::new("remote-tun-pair")
                                        .primary()
                                        .xsmall()
                                        .label("Pair Device")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pair_remote_tunnel(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("remote-tun-toggle")
                                    .ghost()
                                    .xsmall()
                                    .disabled(self.remote_busy)
                                    .label(if tun_enabled { "Disable" } else { "Enable" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_remote_tunnel(!tun_enabled, cx);
                                    })),
                            ),
                    )
                    .child(
                        div().text_meta().text_color(c::text_subtle()).child(
                            tun_url
                                .or(s.tunnel_error)
                                .unwrap_or_else(|| s.tunnel.message.clone()),
                        ),
                    ),
            );

            // 4. Android USB (ADB)
            let usb_active = s.usb.clone();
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
                        .child(div().flex_1())
                        .when(usb_active.is_some(), |r| {
                            r.child(
                                Button::new("remote-usb-disconnect")
                                    .ghost()
                                    .xsmall()
                                    .disabled(self.remote_busy)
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
                                    .disabled(self.remote_busy || !dev.authorized)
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

            // Paired devices list
            if !s.devices.is_empty() {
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
        } else {
            transports_card = transports_card.child(
                div()
                    .px_3p5()
                    .py_3()
                    .text_meta()
                    .text_color(c::text_subtle())
                    .child(
                        "Click Refresh to check LAN, Tailscale, Tunnel, and USB companion status.",
                    ),
            );
            root = root.child(transports_card);
        }

        root.into_any_element()
    }
}
