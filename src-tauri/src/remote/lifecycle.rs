use super::*;

pub(super) async fn start_usb_listener(
    app: &AppHandle,
    core: &Arc<Core>,
    device: usb::Device,
) -> Result<(), String> {
    if app.asset_resolver().get("remote.html".into()).is_none() {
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
    tauri::async_runtime::spawn(async move {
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
    let (current, has_paired_usb, paused, tunnel_origin, already_pushed, has_paired_tunnel) = {
        let inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = remote_auth::now();
        let paired_usb = inner
            .auth
            .saved
            .devices
            .iter()
            .any(|d| d.usb && d.expires_at > now);
        let paired_tunnel = inner
            .auth
            .saved
            .devices
            .iter()
            .any(|d| d.tunnel && d.expires_at > now);
        (
            inner.usb.as_ref().map(|link| link.device.clone()),
            paired_usb,
            inner.usb_paused,
            inner.tunnel.as_ref().map(|link| link.origin.clone()),
            inner.pushed_tunnel.clone(),
            paired_tunnel,
        )
    };
    if let Some(origin) = tunnel_origin {
        if (has_paired_tunnel || has_paired_usb) && !paused && usb::executable().is_some() {
            if let Ok(attached) = usb::devices().await {
                for device in attached.into_iter().filter(|d| d.authorized) {
                    if already_pushed
                        .as_ref()
                        .is_some_and(|(s, o)| s == &device.serial && o == &origin)
                    {
                        continue;
                    }
                    if let Ok(Some(package)) = usb::find_installed_package(&device.serial).await {
                        let url = {
                            let mut inner = core
                                .inner
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            let (token, _) = inner.auth.invite(remote_auth::now());
                            inner.auth.mark_pairing(false, false, true);
                            inner.pushed_tunnel = Some((device.serial.clone(), origin.clone()));
                            format!("{origin}/#pair={token}")
                        };
                        if usb::open(&device.serial, package, &url).await.is_ok() {
                            publish(app, &core);
                        }
                        break;
                    }
                }
            }
        }
    }
    if let Some(device) = current {
        let Ok(attached) = usb::devices().await else {
            return;
        };
        let online = attached
            .iter()
            .any(|d| d.serial == device.serial && d.authorized);
        if !online {
            take_usb(&core);
            publish(app, &core);
        } else if !usb::tunnel_active(&device.serial).await {
            let _ = usb::connect(&device.serial).await;
        }
        return;
    }
    if !has_paired_usb || paused || usb::executable().is_none() {
        return;
    }
    let Ok(attached) = usb::devices().await else {
        return;
    };
    for device in attached.into_iter().filter(|d| d.authorized) {
        if matches!(
            usb::find_installed_package(&device.serial).await,
            Ok(Some(_))
        ) && start_usb_listener(app, &core, device).await.is_ok()
        {
            publish(app, &core);
            break;
        }
    }
}

#[tauri::command]
pub async fn remote_usb_devices() -> Result<Vec<usb::Device>, String> {
    usb::devices().await
}

#[tauri::command]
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

#[tauri::command]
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
    let url = {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (token, _) = inner.auth.invite(remote_auth::now());
        inner.auth.mark_pairing(true, false, false);
        format!("{}/#pair={token}", usb::ORIGIN)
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

#[tauri::command]
pub async fn remote_usb_pair_lan(app: AppHandle, serial: String) -> Result<Status, String> {
    let core = app.state::<RemoteState>().0.clone();
    let _operation = core.operation.lock().await;
    let (_device, package) = usb::require_phone(&serial).await?;
    let origin = ensure_lan_locked(&app, &core).await?;
    // Hand off from USB-only loopback to Wi-Fi so unplugging USB keeps working seamlessly.
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .usb_paused = true;
    if let Some(prev) = take_usb(&core) {
        usb::disconnect(&prev.serial).await;
    } else {
        usb::disconnect(&serial).await;
    }
    let url = {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (token, _) = inner.auth.invite(remote_auth::now());
        inner.auth.mark_pairing(false, true, false);
        format!("{origin}/#pair={token}")
    };
    if let Err(error) = usb::open(&serial, package, &url).await {
        publish(&app, &core);
        return Err(error);
    }
    publish(&app, &core);
    Ok(status(&core))
}

#[tauri::command]
pub async fn remote_usb_pair_anywhere(app: AppHandle, serial: String) -> Result<Status, String> {
    let core = app.state::<RemoteState>().0.clone();
    let _operation = core.operation.lock().await;
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .usb_paused = false;
    let (_device, package) = usb::require_phone(&serial).await?;
    let origin = ensure_tunnel_locked(&app, &core).await?;
    let url = {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (token, _) = inner.auth.invite(remote_auth::now());
        inner.auth.mark_pairing(false, false, true);
        inner.pushed_tunnel = Some((serial.clone(), origin.clone()));
        format!("{origin}/#pair={token}")
    };
    if let Err(error) = usb::open(&serial, package, &url).await {
        let mut inner = core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.pushed_tunnel = None;
        drop(inner);
        publish(&app, &core);
        return Err(error);
    }
    publish(&app, &core);
    Ok(status(&core))
}

pub(super) async fn start_lan_listener(
    app: &AppHandle,
    core: &Arc<Core>,
    ip: std::net::Ipv4Addr,
) -> Result<(), String> {
    if app.asset_resolver().get("remote.html".into()).is_none() {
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
    tauri::async_runtime::spawn(async move {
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

#[tauri::command]
pub fn remote_lan_check(app: AppHandle) -> Status {
    let core = &app.state::<RemoteState>().0;
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .lan_status = lan::status();
    publish(&app, core);
    status(core)
}

#[tauri::command]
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

#[tauri::command]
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
    let (token, code) = inner.auth.invite(remote_auth::now());
    inner.auth.mark_pairing(false, true, false);
    let url = format!("{origin}/#pair={token}");
    let qr = qrcode::QrCode::new(url.as_bytes()).map_err(|e| e.to_string())?;
    let svg = qr
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(256, 256)
        .build();
    let invitation = Invitation {
        url,
        svg,
        code,
        expires_at: remote_auth::now() + remote_auth::PAIR_SECONDS,
    };
    drop(inner);
    publish(&app, core);
    Ok(invitation)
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
    if app.asset_resolver().get("remote.html".into()).is_none() {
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
    tauri::async_runtime::spawn(async move {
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

#[tauri::command]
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

#[tauri::command]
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
    let (token, code) = inner.auth.invite(remote_auth::now());
    inner.auth.mark_pairing(false, false, true);
    let url = format!("{origin}/#pair={token}");
    let qr = qrcode::QrCode::new(url.as_bytes()).map_err(|e| e.to_string())?;
    let svg = qr
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(256, 256)
        .build();
    let invitation = Invitation {
        url,
        svg,
        code,
        expires_at: remote_auth::now() + remote_auth::PAIR_SECONDS,
    };
    drop(inner);
    publish(&app, core);
    Ok(invitation)
}

#[tauri::command]
pub fn remote_status(state: tauri::State<RemoteState>) -> Status {
    status(&state.0)
}

#[tauri::command]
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

#[tauri::command]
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
    if app.asset_resolver().get("remote.html".into()).is_none() {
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
    tauri::async_runtime::spawn(async move {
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
