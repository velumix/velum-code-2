use super::*;

pub(super) async fn start_usb_listener(
    app: &AppHandle,
    core: &Arc<Core>,
    device: usb::Device,
) -> Result<(), String> {
    if super::bundled_asset("remote.html").is_none() {
        return Err("Build the phone interface and restart VelumCode.".into());
    }
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, usb::PORT))
        .await
        .map_err(|_| {
            "USB port 43827 is in use. Close the other app using that port and try again."
        })?;
    usb::connect(&device.serial).await?;
    let (stop, stopped) = oneshot::channel();
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .usb = Some(UsbLink {
        device,
        _stop: stop,
    });
    let web = WebState {
        core: core.clone(),
        app: Some(app.clone()),
        transport: Transport::Usb,
    };
    let handle = app.clone();
    crate::async_runtime::spawn(async move {
        if axum::serve(listener, router(web))
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .is_err()
        {
            let _ = remote_usb_disconnect(handle).await;
        }
    });
    Ok(())
}

pub(super) async fn maintain_usb(app: &AppHandle) {
    let Some(state) = app.try_state::<RemoteState>() else {
        return;
    };
    let core = state.0.clone();
    let Ok(_operation) = core.operation.try_lock() else {
        return;
    };
    let (current, paused, mut tailscale_origin, tunnel_origin, already_pushed_usb) = {
        let inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            inner.usb.as_ref().map(|link| link.device.clone()),
            inner.usb_paused,
            inner.origin.clone(),
            inner.tunnel.as_ref().map(|link| link.origin.clone()),
            inner.pushed_usb.clone(),
        )
    };

    if paused || usb::executable().is_none() {
        return;
    }

    let Ok(attached) = usb::devices().await else {
        return;
    };

    // If the currently linked USB device was unplugged, tear down cleanly and reset push memory.
    if let Some(device) = current.as_ref() {
        let online = attached
            .iter()
            .any(|d| d.serial == device.serial && d.authorized);
        if !online {
            take_usb(&core);
            let mut inner = core
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.pushed_usb = None;
            inner.pushed_tunnel = None;
            drop(inner);
            publish(app, &core);
            return;
        } else if !usb::tunnel_active(&device.serial).await {
            let _ = usb::connect(&device.serial).await;
        }
    } else if already_pushed_usb.is_some()
        && !attached.iter().any(|d| {
            d.authorized
                && already_pushed_usb
                    .as_ref()
                    .is_some_and(|(s, _)| s == &d.serial)
        })
    {
        core.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pushed_usb = None;
    }

    // Find the first authorized USB phone with VelumCode Mobile installed.
    let mut target_phone: Option<(usb::Device, &'static str)> = None;
    for device in attached.into_iter().filter(|d| d.authorized) {
        if let Ok(Some(package)) = usb::find_installed_package(&device.serial).await {
            target_phone = Some((device, package));
            break;
        }
    }
    let Some((device, package)) = target_phone else {
        return;
    };

    // 1. Always ensure the loopback USB listener + `adb reverse tcp:43827` is active for this phone.
    if current.is_none() && start_usb_listener(app, &core, device.clone()).await.is_ok() {
        publish(app, &core);
    }

    // 2. Auto-detect Tailscale on Desktop and start Tailscale HTTPS Serve automatically if signed in!
    if tailscale_origin.is_none() {
        let ts_info = tailscale::status().await;
        core.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tailscale = ts_info.clone();
        if ts_info.connected && ts_info.hostname.is_some() {
            if start(app, &core).await.is_ok() {
                tailscale_origin = core
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .origin
                    .clone();
                publish(app, &core);
            }
        }
    }

    // 3. Determine the preferred origin (Tailscale HTTPS -> Tunnel HTTPS -> USB loopback)
    //    and auto-push the handoff deep link once per (serial, preferred_origin) plug-in.
    let preferred_origin = tailscale_origin
        .clone()
        .or_else(|| tunnel_origin.clone())
        .unwrap_or_else(|| usb::ORIGIN.to_string());

    let already_pushed = already_pushed_usb
        .as_ref()
        .is_some_and(|(s, o)| s == &device.serial && o == &preferred_origin);
    if already_pushed {
        return;
    }

    let maybe_url = {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = remote_auth::now();
        // Do not clobber an active unexpired QR pairing session.
        if inner
            .auth
            .pairing
            .as_ref()
            .is_some_and(|p| p.expires_at > now)
        {
            None
        } else {
            let (token, _) = inner.auth.invite(now);
            let using_tailscale = tailscale_origin.is_some();
            let using_tunnel = !using_tailscale && tunnel_origin.is_some();
            inner.auth.mark_pairing(true, false, using_tunnel);
            if using_tailscale {
                inner.auth.mark_pairing_tailscale(true);
            }
            inner.pushed_usb = Some((device.serial.clone(), preferred_origin.clone()));
            let handoff = if using_tailscale || using_tunnel {
                format!("{preferred_origin}/#pair={token},usb={}", usb::ORIGIN)
            } else {
                format!("{}/#pair={token}", usb::ORIGIN)
            };
            Some(handoff)
        }
    };

    if let Some(url) = maybe_url {
        if usb::open(&device.serial, package, &url).await.is_ok() {
            publish(app, &core);
        }
    }
}

pub async fn remote_usb_devices() -> Result<Vec<usb::Device>, String> {
    usb::devices().await
}

pub async fn remote_usb_disconnect(app: AppHandle) -> Status {
    let core = app.state::<RemoteState>().0.clone();
    let _operation = core.operation.lock().await;
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .usb_paused = true;
    if let Some(device) = take_usb(&core) {
        usb::disconnect(&device.serial).await;
    }
    publish(&app, &core);
    status(&core)
}

pub async fn remote_usb_connect(app: AppHandle, serial: String) -> Result<Status, String> {
    let core = app.state::<RemoteState>().0.clone();
    let _operation = core.operation.lock().await;
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .usb_paused = false;
    let (device, package) = usb::require_phone(&serial).await?;
    let current = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .usb
        .as_ref()
        .map(|link| link.device.serial.clone());
    if current.as_ref().is_some_and(|s| s != &serial) {
        return Err("Disconnect the current USB phone before connecting another.".into());
    }
    if current.is_none() {
        start_usb_listener(&app, &core, device).await?;
    } else {
        usb::connect(&serial).await?;
    }
    // Auto-start Tailscale Serve when Tailscale is connected on Desktop so USB
    // immediately bootstraps wireless Tailscale access with USB fallback.
    let mut tailscale_origin = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .origin
        .clone();
    if tailscale_origin.is_none() {
        let ts_info = tailscale::status().await;
        core.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tailscale = ts_info.clone();
        if ts_info.connected && ts_info.hostname.is_some() && start(&app, &core).await.is_ok() {
            tailscale_origin = core
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .origin
                .clone();
        }
    }
    let url = {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (token, _) = inner.auth.invite(remote_auth::now());
        inner.auth.mark_pairing(true, false, false);
        if let Some(ts) = tailscale_origin {
            inner.auth.mark_pairing_tailscale(true);
            inner.pushed_usb = Some((serial.clone(), ts.clone()));
            format!("{ts}/#pair={token},usb={}", usb::ORIGIN)
        } else {
            inner.pushed_usb = Some((serial.clone(), usb::ORIGIN.to_string()));
            format!("{}/#pair={token}", usb::ORIGIN)
        }
    };
    if let Err(error) = usb::open(&serial, package, &url).await {
        take_usb(&core);
        usb::disconnect(&serial).await;
        publish(&app, &core);
        return Err(error);
    }
    publish(&app, &core);
    Ok(status(&core))
}

pub(super) async fn ensure_lan_locked(app: &AppHandle, core: &Arc<Core>) -> Result<String, String> {
    let ip = lan::local_ipv4().ok_or_else(|| {
        let info = lan::status();
        core.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .lan_status = info.clone();
        info.message
    })?;
    if let Some(origin) = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .lan
        .as_ref()
        .filter(|link| link.ip == ip)
        .map(|link| link.origin.clone())
    {
        return Ok(origin);
    }
    shutdown_lan(core);
    if let Err(error) = start_lan_listener(app, core, ip).await {
        core.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .lan_error = Some(error.clone());
        publish(app, core);
        return Err(error);
    }
    {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.auth.saved.lan_enabled = true;
        if let Err(error) = core.persist(&inner.auth.saved) {
            inner.auth.saved.lan_enabled = false;
            drop(inner);
            shutdown_lan(core);
            publish(app, core);
            return Err(error);
        }
    }
    Ok(lan::origin(ip))
}

pub(super) async fn start_lan_listener(
    app: &AppHandle,
    core: &Arc<Core>,
    ip: std::net::Ipv4Addr,
) -> Result<(), String> {
    if super::bundled_asset("remote.html").is_none() {
        return Err("Build the phone interface and restart VelumCode.".into());
    }
    let listener = tokio::net::TcpListener::bind((ip, lan::PORT))
        .await
        .map_err(|_| {
            "Local network port 43828 is in use. Close the other app using that port and try again."
        })?;
    let origin = lan::origin(ip);
    let (stop, stopped) = oneshot::channel();
    {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.lan = Some(LanLink {
            ip,
            origin,
            _stop: stop,
        });
        inner.lan_status = lan::status();
        inner.lan_error = None;
    }
    let web = WebState {
        core: core.clone(),
        app: Some(app.clone()),
        transport: Transport::Lan,
    };
    let handle = app.clone();
    crate::async_runtime::spawn(async move {
        if let Err(error) = axum::serve(listener, router(web))
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
        {
            let core = &handle.state::<RemoteState>().0;
            shutdown_lan(core);
            core.inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .lan_error = Some(format!("Local network stopped: {error}"));
            publish(&handle, core);
        }
    });
    Ok(())
}

pub(super) async fn maintain_lan(app: &AppHandle) {
    let Some(state) = app.try_state::<RemoteState>() else {
        return;
    };
    let core = state.0.clone();
    let Ok(_operation) = core.operation.try_lock() else {
        return;
    };
    let (want, current_ip) = {
        let inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            inner.auth.saved.lan_enabled,
            inner.lan.as_ref().map(|link| link.ip),
        )
    };
    let detected = lan::local_ipv4();
    if !want {
        let fresh = lan::status();
        let changed = {
            let mut inner = core
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let diff = inner.lan_status.ip != fresh.ip;
            inner.lan_status = fresh;
            diff
        };
        if changed {
            publish(app, &core);
        }
        return;
    }
    if current_ip == detected && detected.is_some() {
        return;
    }
    shutdown_lan(&core);
    if let Some(ip) = detected {
        if let Err(error) = start_lan_listener(app, &core, ip).await {
            core.inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .lan_error = Some(error);
        }
    } else {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.lan_status = lan::status();
        inner.lan_error = Some("Local Wi-Fi disconnected. Reconnect to your network.".into());
    }
    publish(app, &core);
}

pub fn remote_lan_check(app: AppHandle) -> Status {
    let core = &app.state::<RemoteState>().0;
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .lan_status = lan::status();
    publish(&app, core);
    status(core)
}

pub async fn remote_lan_enable(app: AppHandle, enabled: bool) -> Result<Status, String> {
    let core = app.state::<RemoteState>().0.clone();
    let _operation = core.operation.lock().await;
    if !enabled {
        shutdown_lan(&core);
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.auth.saved.lan_enabled = false;
        inner.lan_error = None;
        inner.lan_status = lan::status();
        core.persist(&inner.auth.saved)?;
        drop(inner);
        publish(&app, &core);
        return Ok(status(&core));
    }
    ensure_lan_locked(&app, &core).await?;
    publish(&app, &core);
    Ok(status(&core))
}

pub fn remote_lan_pair(app: AppHandle) -> Result<Invitation, String> {
    let core = &app.state::<RemoteState>().0;
    let mut inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let origin = inner
        .lan
        .as_ref()
        .map(|link| link.origin.clone())
        .ok_or("Enable local Wi-Fi access first.")?;
    let now = remote_auth::now();
    let (token, code) = inner.auth.invite(now);
    inner.auth.mark_pairing(false, true, false);
    let url = format!("{origin}/#pair={token}");
    let invitation = build_invitation(url, code, now + remote_auth::PAIR_SECONDS)?;
    drop(inner);
    publish(&app, core);
    Ok(invitation)
}

pub async fn remote_lan_connect(app: AppHandle) -> Result<(Status, Invitation), String> {
    remote_lan_enable(app.clone(), true).await?;
    let invitation = remote_lan_pair(app.clone())?;
    let core = &app.state::<RemoteState>().0;
    Ok((status(core), invitation))
}

pub(super) async fn ensure_tunnel_locked(
    app: &AppHandle,
    core: &Arc<Core>,
) -> Result<String, String> {
    if let Some(origin) = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .tunnel
        .as_ref()
        .map(|link| link.origin.clone())
    {
        return Ok(origin);
    }
    if super::bundled_asset("remote.html").is_none() {
        return Err(
            "The phone interface is missing. Build the frontend and restart VelumCode.".into(),
        );
    }
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let (child, origin) = match tunnel::start(port).await {
        Ok(ok) => ok,
        Err(error) => {
            let mut inner = core
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.tunnel_status = tunnel::status();
            inner.tunnel_error = Some(error.clone());
            drop(inner);
            publish(app, core);
            return Err(error);
        }
    };
    let (stop, stopped) = oneshot::channel();
    {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.auth.saved.tunnel_enabled = true;
        if let Err(error) = core.persist(&inner.auth.saved) {
            inner.auth.saved.tunnel_enabled = false;
            drop(inner);
            let mut child = child;
            let _ = child.start_kill();
            return Err(error);
        }
        inner.tunnel = Some(TunnelLink {
            origin: origin.clone(),
            _stop: stop,
            process: Some(child),
        });
        inner.tunnel_status = tunnel::status();
        inner.tunnel_error = None;
    }
    let web = WebState {
        core: core.clone(),
        app: Some(app.clone()),
        transport: Transport::Tunnel,
    };
    let handle = app.clone();
    crate::async_runtime::spawn(async move {
        if let Err(error) = axum::serve(listener, router(web))
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
        {
            let core = &handle.state::<RemoteState>().0;
            shutdown_tunnel(core);
            core.inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tunnel_error = Some(format!("Anywhere tunnel stopped: {error}"));
            publish(&handle, core);
        }
    });
    Ok(origin)
}

pub async fn remote_tunnel_enable(app: AppHandle, enabled: bool) -> Result<Status, String> {
    let core = app.state::<RemoteState>().0.clone();
    let _operation = core.operation.lock().await;
    if !enabled {
        shutdown_tunnel(&core);
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.auth.saved.tunnel_enabled = false;
        inner.tunnel_error = None;
        inner.pushed_tunnel = None;
        inner.tunnel_status = tunnel::status();
        core.persist(&inner.auth.saved)?;
        drop(inner);
        publish(&app, &core);
        return Ok(status(&core));
    }
    ensure_tunnel_locked(&app, &core).await?;
    publish(&app, &core);
    Ok(status(&core))
}

pub fn remote_tunnel_pair(app: AppHandle) -> Result<Invitation, String> {
    let core = &app.state::<RemoteState>().0;
    let mut inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let origin = inner
        .tunnel
        .as_ref()
        .map(|link| link.origin.clone())
        .ok_or("Enable Anywhere access first.")?;
    let now = remote_auth::now();
    let (token, code) = inner.auth.invite(now);
    inner.auth.mark_pairing(false, false, true);
    let url = format!("{origin}/#pair={token}");
    let invitation = build_invitation(url, code, now + remote_auth::PAIR_SECONDS)?;
    drop(inner);
    publish(&app, core);
    Ok(invitation)
}

pub async fn remote_tunnel_connect(app: AppHandle) -> Result<(Status, Invitation), String> {
    remote_tunnel_enable(app.clone(), true).await?;
    let invitation = remote_tunnel_pair(app.clone())?;
    let core = &app.state::<RemoteState>().0;
    Ok((status(core), invitation))
}

pub fn remote_status(state: crate::State<RemoteState>) -> Status {
    status(&state.0)
}

pub async fn remote_check_tailscale(app: AppHandle) -> Status {
    let info = tailscale::status().await;
    let core = &app.state::<RemoteState>().0;
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .tailscale = info;
    publish(&app, core);
    status(core)
}

pub async fn remote_enable(app: AppHandle, enabled: bool) -> Result<Status, String> {
    let core = app.state::<RemoteState>().0.clone();
    let _operation = core.operation.lock().await;
    if !enabled {
        shutdown_tailscale(&app);
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.auth.saved.enabled = false;
        inner.error = None;
        core.persist(&inner.auth.saved)?;
        drop(inner);
        publish(&app, &core);
        return Ok(status(&core));
    }
    if core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .origin
        .is_some()
    {
        return Ok(status(&core));
    }
    let result = start(&app, &core).await;
    if let Err(error) = &result {
        core.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .error = Some(error.clone());
    }
    publish(&app, &core);
    result.map(|()| status(&core))
}

pub async fn remote_tailscale_connect(app: AppHandle) -> Result<(Status, Invitation), String> {
    remote_enable(app.clone(), true).await?;
    let invitation = remote_pair(app.clone())?;
    let core = &app.state::<RemoteState>().0;
    Ok((status(core), invitation))
}

pub(super) async fn start(app: &AppHandle, core: &Arc<Core>) -> Result<(), String> {
    let info = tailscale::status().await;
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .tailscale = info.clone();
    if !info.connected {
        return Err(info.message);
    }
    let hostname = info
        .hostname
        .ok_or("Enable MagicDNS in Tailscale, then try again.")?;
    if !hostname.ends_with(".ts.net")
        || !hostname
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("Tailscale did not provide a valid private DNS name.".into());
    }
    if super::bundled_asset("remote.html").is_none() {
        return Err(
            "The phone interface is missing. Build the frontend and restart VelumCode.".into(),
        );
    }
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let child = tailscale::start(port).await?;
    let origin = format!("https://{hostname}:{}", tailscale::HTTPS_PORT);
    let (stop, stopped) = oneshot::channel();
    {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.auth.saved.enabled = true;
        if let Err(error) = core.persist(&inner.auth.saved) {
            inner.auth.saved.enabled = false;
            return Err(error);
        }
        inner.origin = Some(origin);
        inner.serve = Some(child);
        inner.server = Some(stop);
        inner.error = None;
    }
    let web = WebState {
        core: core.clone(),
        app: Some(app.clone()),
        transport: Transport::Tailscale,
    };
    let handle = app.clone();
    crate::async_runtime::spawn(async move {
        if let Err(error) = axum::serve(listener, router(web))
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
        {
            let core = &handle.state::<RemoteState>().0;
            shutdown_tailscale(&handle);
            core.inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .error = Some(format!("Remote access stopped: {error}"));
            publish(&handle, core);
        }
    });
    Ok(())
}
