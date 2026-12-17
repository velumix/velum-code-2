//! Tailscale HTTPS and authorized USB forwarding use separate loopback listeners.
//! HTTP clients have a deliberately small API and never receive backend IPC access.
use crate::AppHandle;
use crate::{
    lan,
    remote_auth::{self, Auth, Device, Pending, Saved},
    runner,
    session_log::SessionLog,
    tailscale, tunnel, usb,
};
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive},
        IntoResponse, Response, Sse,
    },
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{oneshot, watch};

const EMBEDDED_REMOTE_HTML: &[u8] = include_bytes!("assets/remote.html");
const EMBEDDED_REMOTE_JS: &[u8] = include_bytes!("assets/remote.js");

/// One bundled phone-interface file served strictly from compile-time embedded
/// assets (`remote.html` + `assets/remote.js`). Never loads unverified files
/// from on-disk `dist/` or `remote-assets/` directories beside the executable.
pub(super) fn bundled_asset(name: &str) -> Option<(Vec<u8>, &'static str)> {
    match name {
        "remote.html" => Some((EMBEDDED_REMOTE_HTML.to_vec(), mime_for(name))),
        "assets/remote.js" => Some((EMBEDDED_REMOTE_JS.to_vec(), mime_for(name))),
        _ => None,
    }
}

fn mime_for(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json; charset=utf-8",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

const COOKIE: &str = "__Host-muse";
const USB_COOKIE: &str = "muse-usb";
const LAN_COOKIE: &str = "muse-lan";
const TUNNEL_COOKIE: &str = "__Host-velum-tunnel";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transport {
    Tailscale,
    Usb,
    Lan,
    Tunnel,
}

impl Transport {
    fn allows_device(self, device: &Device) -> bool {
        match self {
            Self::Tailscale => device.tailscale || (!device.usb && !device.lan && !device.tunnel),
            Self::Usb => device.usb,
            Self::Lan => device.lan,
            Self::Tunnel => device.tunnel,
        }
    }
    fn allows_pairing(self, pair: &remote_auth::Pairing) -> bool {
        match self {
            Self::Tailscale => pair.tailscale || (!pair.usb && !pair.lan && !pair.tunnel),
            Self::Usb => pair.usb,
            Self::Lan => pair.lan,
            Self::Tunnel => pair.tunnel,
        }
    }
    fn cookie_name(self) -> &'static str {
        match self {
            Self::Tailscale => COOKIE,
            Self::Usb => USB_COOKIE,
            Self::Lan => LAN_COOKIE,
            Self::Tunnel => TUNNEL_COOKIE,
        }
    }
}

struct UsbLink {
    device: usb::Device,
    _stop: oneshot::Sender<()>,
}

struct LanLink {
    ip: std::net::Ipv4Addr,
    origin: String,
    _stop: oneshot::Sender<()>,
}

struct TunnelLink {
    origin: String,
    _stop: oneshot::Sender<()>,
    process: Option<tokio::process::Child>,
}

struct Inner {
    auth: Auth,
    origin: Option<String>,
    server: Option<oneshot::Sender<()>>,
    serve: Option<tokio::process::Child>,
    tailscale: tailscale::Status,
    error: Option<String>,
    usb: Option<UsbLink>,
    usb_paused: bool,
    lan: Option<LanLink>,
    lan_status: lan::Status,
    lan_error: Option<String>,
    tunnel: Option<TunnelLink>,
    tunnel_status: tunnel::Status,
    tunnel_error: Option<String>,
    pushed_tunnel: Option<(String, String)>,
    pushed_usb: Option<(String, String)>,
}

pub struct Core {
    inner: Mutex<Inner>,
    changes: watch::Sender<u64>,
    operation: tokio::sync::Mutex<()>,
    path: PathBuf,
}
pub struct RemoteState(Arc<Core>);

#[derive(Clone)]
struct WebState {
    core: Arc<Core>,
    app: Option<AppHandle>,
    transport: Transport,
}

impl WebState {
    fn origin(&self, inner: &Inner) -> Option<String> {
        match self.transport {
            Transport::Tailscale => inner.origin.clone(),
            Transport::Usb => inner.usb.as_ref().map(|_| usb::ORIGIN.into()),
            Transport::Lan => inner.lan.as_ref().map(|link| link.origin.clone()),
            Transport::Tunnel => inner.tunnel.as_ref().map(|link| link.origin.clone()),
        }
    }
    fn cookie(&self, token: &str, age: u64) -> String {
        let secure = if matches!(self.transport, Transport::Tailscale | Transport::Tunnel) {
            " Secure;"
        } else {
            ""
        };
        format!(
            "{}={token}; Path=/; HttpOnly;{secure} SameSite=Strict; Max-Age={age}",
            self.transport.cookie_name()
        )
    }
}

#[derive(Clone, Serialize)]
pub struct Status {
    pub enabled: bool,
    pub url: Option<String>,
    pub tailscale: tailscale::Status,
    pub devices: Vec<Device>,
    pub pending: Option<Pending>,
    pub error: Option<String>,
    pub usb: Option<usb::Device>,
    pub lan_enabled: bool,
    pub lan_url: Option<String>,
    pub lan_error: Option<String>,
    pub lan: lan::Status,
    pub tunnel_enabled: bool,
    pub tunnel_url: Option<String>,
    pub tunnel_error: Option<String>,
    pub tunnel: tunnel::Status,
}

type ApiResult = Result<Json<Value>, ApiError>;
#[derive(Debug)]
struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}
fn bad(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, message.into())
}
fn unauthorized() -> ApiError {
    ApiError(
        StatusCode::UNAUTHORIZED,
        "Pair this phone with VelumCode on your desktop.".into(),
    )
}

fn status(core: &Core) -> Status {
    let inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Status {
        enabled: inner.origin.is_some(),
        url: inner.origin.clone(),
        tailscale: inner.tailscale.clone(),
        devices: inner
            .auth
            .saved
            .devices
            .iter()
            .filter(|d| d.effective_expires_at() > remote_auth::now())
            .map(Device::public)
            .collect(),
        pending: inner.auth.pending(remote_auth::now()),
        error: inner.error.clone(),
        usb: inner.usb.as_ref().map(|link| link.device.clone()),
        lan_enabled: inner.lan.is_some(),
        lan_url: inner.lan.as_ref().map(|link| link.origin.clone()),
        lan_error: inner.lan_error.clone(),
        lan: inner.lan_status.clone(),
        tunnel_enabled: inner.tunnel.is_some(),
        tunnel_url: inner.tunnel.as_ref().map(|link| link.origin.clone()),
        tunnel_error: inner.tunnel_error.clone(),
        tunnel: inner.tunnel_status.clone(),
    }
}

impl Core {
    fn persist(&self, saved: &Saved) -> Result<(), String> {
        let parent = self
            .path
            .parent()
            .ok_or("Remote settings directory is unavailable.")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(
            &temporary,
            serde_json::to_vec_pretty(saved).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        std::fs::rename(temporary, &self.path).map_err(|e| e.to_string())
    }
    fn notify(&self) {
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let config = crate::paths::config_dir_override().unwrap_or(app.path().app_config_dir()?);
    let path = config.join("remote.json");
    let saved: Saved = std::fs::read(&path)
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default();
    let resume = saved.enabled;
    let resume_lan = saved.lan_enabled;
    let resume_tunnel = saved.tunnel_enabled;
    let (changes, _) = watch::channel(0);
    let core = Arc::new(Core {
        inner: Mutex::new(Inner {
            auth: Auth::new(saved),
            origin: None,
            server: None,
            serve: None,
            tailscale: tailscale::Status::default(),
            error: None,
            usb: None,
            usb_paused: false,
            lan: None,
            lan_status: lan::status(),
            lan_error: None,
            tunnel: None,
            tunnel_status: tunnel::status(),
            tunnel_error: None,
            pushed_tunnel: None,
            pushed_usb: None,
        }),
        changes,
        operation: tokio::sync::Mutex::new(()),
        path,
    });
    app.manage(RemoteState(core));
    let handle = app.handle().clone();
    crate::async_runtime::spawn(async move {
        if resume_tunnel {
            let _ = remote_tunnel_enable(handle.clone(), true).await;
        }
        maintain_usb(&handle).await;
        if resume_lan {
            let _ = remote_lan_enable(handle.clone(), true).await;
        }
        if resume {
            let _ = remote_enable(handle.clone(), true).await;
        } else {
            let _ = remote_check_tailscale(handle.clone()).await;
        }
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if handle
                .state::<crate::desktop::DesktopState>()
                .quitting
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                break;
            }
            let core = &handle.state::<RemoteState>().0;
            let stopped = core
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .serve
                .as_mut()
                .is_some_and(|child| child.try_wait().map_or(true, |exit| exit.is_some()));
            if stopped {
                shutdown_tailscale(&handle);
                core.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).error = Some("Tailscale disconnected. Check its connection, then enable remote access again.".into());
                let _ = remote_check_tailscale(handle.clone()).await;
            }
            let tunnel_stopped = core
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tunnel
                .as_mut()
                .and_then(|link| link.process.as_mut())
                .is_some_and(|child| child.try_wait().map_or(true, |exit| exit.is_some()));
            if tunnel_stopped {
                shutdown_tunnel(core);
                core.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).tunnel_error = Some(
                    "Anywhere tunnel disconnected. Check your internet connection and turn it back on."
                        .into(),
                );
                publish(&handle, core);
            }
            maintain_usb(&handle).await;
            maintain_lan(&handle).await;
        }
    });
    Ok(())
}

pub fn changed(app: &AppHandle) {
    if let Some(state) = app.try_state::<RemoteState>() {
        state.0.notify();
    }
}
fn publish(app: &AppHandle, core: &Core) {
    core.notify();
    let _ = app.emit("remote-status", status(core));
}

fn shutdown_tailscale(app: &AppHandle) {
    if let Some(state) = app.try_state::<RemoteState>() {
        let mut inner = state
            .0
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.origin = None;
        if inner
            .auth
            .pairing
            .as_ref()
            .is_some_and(|pair| Transport::Tailscale.allows_pairing(pair) && !pair.usb)
        {
            inner.auth.pairing = None;
        }
        if let Some(server) = inner.server.take() {
            let _ = server.send(());
        }
        if let Some(mut child) = inner.serve.take() {
            let _ = child.start_kill();
        }
        state.0.notify();
    }
}

fn shutdown_lan(core: &Core) {
    let mut inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if inner
        .auth
        .pairing
        .as_ref()
        .is_some_and(|pair| Transport::Lan.allows_pairing(pair))
    {
        inner.auth.pairing = None;
    }
    inner.lan = None;
    core.notify();
}

fn shutdown_tunnel(core: &Core) {
    let mut inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if inner
        .auth
        .pairing
        .as_ref()
        .is_some_and(|pair| Transport::Tunnel.allows_pairing(pair))
    {
        inner.auth.pairing = None;
    }
    if let Some(mut link) = inner.tunnel.take() {
        if let Some(mut child) = link.process.take() {
            let _ = child.start_kill();
        }
    }
    core.notify();
}

fn take_usb(core: &Core) -> Option<usb::Device> {
    let mut inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if inner
        .auth
        .pairing
        .as_ref()
        .is_some_and(|pair| Transport::Usb.allows_pairing(pair) && !pair.tailscale)
    {
        inner.auth.pairing = None;
    }
    inner.usb.take().map(|link| link.device)
}

pub fn shutdown(app: &AppHandle) {
    shutdown_tailscale(app);
    if let Some(state) = app.try_state::<RemoteState>() {
        shutdown_lan(&state.0);
        shutdown_tunnel(&state.0);
        if let Some(device) = take_usb(&state.0) {
            crate::async_runtime::spawn(async move {
                usb::disconnect(&device.serial).await;
            });
        }
        state.0.notify();
    }
}

#[derive(Clone, Serialize)]
pub struct Invitation {
    pub url: String,
    pub svg: String,
    pub code: String,
    pub expires_at: u64,
    pub qr_size: usize,
    pub qr_modules: Vec<bool>,
}

pub(super) fn build_invitation(
    url: String,
    code: String,
    expires_at: u64,
) -> Result<Invitation, String> {
    let qr = qrcode::QrCode::new(url.as_bytes()).map_err(|e| e.to_string())?;
    let qr_size = qr.width();
    let qr_modules: Vec<bool> = qr
        .to_colors()
        .into_iter()
        .map(|color| color == qrcode::Color::Dark)
        .collect();
    let svg = qr
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(256, 256)
        .build();
    Ok(Invitation {
        url,
        svg,
        code,
        expires_at,
        qr_size,
        qr_modules,
    })
}

pub fn remote_pair(app: AppHandle) -> Result<Invitation, String> {
    let core = &app.state::<RemoteState>().0;
    let mut inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let origin = inner.origin.clone().ok_or("Enable remote access first.")?;
    let now = remote_auth::now();
    let (token, code) = inner.auth.invite(now);
    let url = format!("{origin}/#pair={token}");
    let invitation = build_invitation(url, code, now + remote_auth::PAIR_SECONDS)?;
    drop(inner);
    publish(&app, core);
    Ok(invitation)
}

pub fn remote_approve(app: AppHandle, code: String, control: bool) -> Result<(), String> {
    let core = &app.state::<RemoteState>().0;
    let mut inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    inner.auth.approve(&code, control, remote_auth::now())?;
    if let Err(error) = core.persist(&inner.auth.saved) {
        if let Some(device) = inner.auth.pairing.as_mut().and_then(|p| p.device.take()) {
            inner.auth.saved.devices.retain(|d| d.id != device.id);
        }
        return Err(error);
    }
    drop(inner);
    publish(&app, core);
    Ok(())
}

pub fn remote_cancel_pairing(app: AppHandle) {
    let core = &app.state::<RemoteState>().0;
    core.inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .auth
        .pairing = None;
    publish(&app, core);
}

pub fn remote_revoke(app: AppHandle, id: String) -> Result<(), String> {
    let core = &app.state::<RemoteState>().0;
    let mut inner = core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    inner.auth.saved.devices.retain(|d| d.id != id);
    // A consumed pairing must never re-issue a revoked cookie.
    if inner
        .auth
        .pairing
        .as_ref()
        .is_some_and(|p| p.device.as_ref().is_some_and(|d| d.id == id))
    {
        inner.auth.pairing = None;
    }
    let result = core.persist(&inner.auth.saved);
    drop(inner);
    publish(&app, core);
    result
}

fn router(state: WebState) -> Router {
    Router::new()
        .route("/api/me", get(me))
        .route("/api/usb/bootstrap", get(usb_bootstrap))
        .route("/api/usb/request-pair", post(usb_request_pair))
        .route("/api/logout", post(logout))
        .route("/api/pair/claim", post(claim))
        .route("/api/pair/finish", post(finish))
        .route("/api/sessions", get(sessions))
        .route("/api/sessions/new", post(new_session))
        .route("/api/projects", get(projects))
        .route("/api/sessions/{id}", get(replay))
        .route("/api/sessions/{id}/send", post(send))
        .route("/api/sessions/{id}/steer", post(steer))
        .route("/api/sessions/{id}/respond", post(respond))
        .route("/api/sessions/{id}/queue", post(queue))
        .route("/api/sessions/{id}/stop", post(stop))
        .route("/api/sessions/{id}/close", post(close_session))
        .route("/api/sessions/{id}/options", post(configure))
        .route("/api/sessions/{id}/permissions", post(set_permissions))
        .route(
            "/api/sessions/{id}/attach",
            post(attach).layer(DefaultBodyLimit::max(14 * 1024 * 1024)),
        )
        .route("/api/sessions/{id}/git", get(git_context))
        .route("/api/sessions/{id}/git/state", get(git_workstation_state))
        .route("/api/sessions/{id}/git/diff", post(git_workstation_diff))
        .route(
            "/api/sessions/{id}/git/action",
            post(git_workstation_action),
        )
        .route(
            "/api/sessions/{id}/terminal",
            get(terminal_poll).post(terminal_action),
        )
        .route(
            "/api/sessions/{id}/skills",
            get(session_skills_get).post(session_skills_action),
        )
        .route("/api/sessions/{id}/memory", post(memory_request))
        .route("/api/sessions/{id}/kanban", post(kanban_request))
        .route("/api/bots", post(bots_request))
        .route("/api/sessions/{id}/bots/{bot}/memory", post(bot_memory))
        .route("/api/sessions/{id}/bots/{bot}/chat", post(bot_chat))
        .route("/api/sessions/{id}/automation", post(automation_request))
        .route("/api/sessions/{id}/diagnostics", get(diagnostics))
        .route("/api/providers/auth", get(providers_auth))
        .route("/api/providers/auth/action", post(providers_auth_action))
        .route("/api/swarm/enable", post(swarm_enable))
        .route("/api/updates", get(updates_get).post(updates_action))
        .route("/api/providers/{provider}/models", get(models))
        .route("/api/routines", get(routines_get))
        .route("/api/routines/run", post(routines_run))
        .route("/api/routines/stop", post(routines_stop))
        .route("/api/market", get(market_get))
        .route("/api/market/install", post(market_install))
        .route("/api/self-improve", get(self_improve_get))
        .route("/api/self-improve/reflect", post(self_improve_reflect))
        .route("/api/beads", get(beads_get))
        .route("/api/beads/action", post(beads_action))
        .route("/api/beads/convoy", post(beads_convoy))
        .route("/api/events", get(events))
        .route("/api/webhooks/{route_id}", post(inbound_webhook))
        .fallback(asset)
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), boundary))
        .with_state(state)
}

/// Host, Origin and CSRF-header checks shared by every remote transport.
/// Pure so the browser-boundary rules stay unit-tested without a server.
fn request_allowed(
    method: &Method,
    headers: &HeaderMap,
    origin: &str,
) -> Result<(), (StatusCode, &'static str)> {
    let host = headers.get("host").and_then(|h| h.to_str().ok());
    if host != origin.split_once("://").map(|(_, host)| host) {
        return Err((StatusCode::FORBIDDEN, "Unrecognized host."));
    }
    let supplied_origin = headers.get("origin").and_then(|h| h.to_str().ok());
    if supplied_origin.is_some_and(|o| o != origin) {
        return Err((StatusCode::FORBIDDEN, "Unrecognized origin."));
    }
    if method != Method::GET
        && method != Method::HEAD
        && (supplied_origin != Some(origin)
            || headers.get("x-muse-request").and_then(|h| h.to_str().ok()) != Some("1"))
    {
        return Err((StatusCode::FORBIDDEN, "Use the VelumCode phone interface."));
    }
    Ok(())
}

async fn inbound_webhook(
    State(state): State<WebState>,
    Path(route_id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let sig = headers
        .get("x-velum-signature")
        .or_else(|| headers.get("x-hub-signature-256"))
        .and_then(|v| v.to_str().ok());
    let Some(gw) = state
        .app
        .as_ref()
        .and_then(|app| app.try_state::<crate::gateways::GatewayState>())
    else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Gateway manager unavailable." })),
        )
            .into_response();
    };
    match gw.handle_inbound_webhook(&route_id, bearer, sig, &body) {
        Ok(result) => (StatusCode::OK, Json(result)).into_response(),
        Err(err) => (StatusCode::UNAUTHORIZED, Json(json!({ "error": err }))).into_response(),
    }
}

async fn boundary(
    State(state): State<WebState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    // Inbound webhooks authenticate with HMAC-SHA256 / Bearer secret instead of browser cookies.
    if request.uri().path().starts_with("/api/webhooks/") {
        return next.run(request).await;
    }
    let origin = state.origin(
        &state
            .core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
    let Some(origin) = origin else {
        return (StatusCode::SERVICE_UNAVAILABLE, "Remote access is off.").into_response();
    };
    if let Err((status, message)) = request_allowed(request.method(), request.headers(), &origin) {
        return (status, message).into_response();
    }
    let mut response = next.run(request).await;
    for (key, value) in [
        ("cache-control", "no-store"), ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"), ("x-frame-options", "DENY"),
        ("content-security-policy", "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"),
        ("permissions-policy", "camera=(), microphone=(), geolocation=()"),
    ] { response.headers_mut().insert(key, HeaderValue::from_static(value)); }
    response
}

fn credential(headers: &HeaderMap, transport: Transport) -> Option<&str> {
    if let Some(bearer) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(bearer);
    }
    headers.get_all("cookie").iter().find_map(|value| {
        value.to_str().ok()?.split(';').find_map(|part| {
            let (name, val) = part.trim().split_once('=')?;
            (name == transport.cookie_name()).then_some(val)
        })
    })
}
fn authenticate(state: &WebState, headers: &HeaderMap, control: bool) -> Result<Device, ApiError> {
    let inner = state
        .core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.origin(&inner).is_none() {
        return Err(unauthorized());
    }
    let device = inner
        .auth
        .authenticate(
            credential(headers, state.transport).unwrap_or_default(),
            remote_auth::now(),
        )
        .filter(|device| state.transport.allows_device(device))
        .ok_or_else(unauthorized)?;
    if control && (!device.effective_control() || state.transport == Transport::Lan) {
        let message = if state.transport == Transport::Lan {
            "Local Wi-Fi (LAN) devices have view-only access over HTTP. Use Tailscale, Cloudflare Tunnel, or USB for full control."
        } else {
            "This phone has view-only access."
        };
        return Err(ApiError(StatusCode::FORBIDDEN, message.into()));
    }
    Ok(device)
}

async fn me(State(state): State<WebState>, headers: HeaderMap) -> ApiResult {
    let device = authenticate(&state, &headers, false)?;
    let (computer, tailscale_url, usb_url) = {
        let inner = state
            .core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let computer = match state.transport {
            Transport::Lan => inner.lan.as_ref().map(|link| link.ip.to_string()),
            Transport::Tunnel => inner
                .tunnel
                .as_ref()
                .and_then(|link| link.origin.strip_prefix("https://").map(str::to_owned)),
            _ => inner.tailscale.hostname.clone(),
        };
        (
            computer,
            inner.origin.clone(),
            inner.usb.as_ref().map(|_| usb::ORIGIN.to_string()),
        )
    };
    Ok(Json(json!({
        "device": device.public(),
        "computer": computer,
        "tailscale_url": tailscale_url,
        "usb_url": usb_url,
    })))
}

/// Loopback-only USB discovery endpoint (404 on every other transport).
/// Exposes zero credentials — only desktop identity and Tailscale/USB availability.
async fn usb_bootstrap(State(state): State<WebState>) -> ApiResult {
    if state.transport != Transport::Usb {
        return Err(ApiError(StatusCode::NOT_FOUND, "Not available.".into()));
    }
    let (computer, tailscale_url, tailscale_connected, tailscale_installed, tailscale_message) = {
        let inner = state
            .core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let computer = inner
            .tailscale
            .hostname
            .clone()
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .or_else(|| std::env::var("HOSTNAME").ok())
            .unwrap_or_else(|| "VelumCode Desktop".into());
        (
            computer,
            inner.origin.clone(),
            inner.tailscale.connected,
            inner.tailscale.installed,
            inner.tailscale.message.clone(),
        )
    };
    Ok(Json(json!({
        "computer": computer,
        "usb_url": usb::ORIGIN,
        "tailscale_url": tailscale_url,
        "tailscale_ready": tailscale_url.is_some(),
        "tailscale_connected": tailscale_connected,
        "tailscale_installed": tailscale_installed,
        "tailscale_message": tailscale_message,
    })))
}

/// Loopback-only USB pairing bootstrap (404 on every other transport).
/// Starts Tailscale Serve if connected on Desktop, mints a dual USB+Tailscale
/// one-time pairing invitation (still requires explicit Desktop Approve).
async fn usb_request_pair(State(state): State<WebState>) -> ApiResult {
    if state.transport != Transport::Usb {
        return Err(ApiError(StatusCode::NOT_FOUND, "Not available.".into()));
    }
    if let Some(app) = &state.app {
        let needs_tailscale = {
            let inner = state
                .core
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.origin.is_none()
        };
        if needs_tailscale {
            let ts = tailscale::status().await;
            if ts.connected && ts.hostname.is_some() {
                let _ = lifecycle::start(app, &state.core).await;
            }
        }
    }
    let (token, code, tailscale_url, computer) = {
        let mut inner = state
            .core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = remote_auth::now();
        let (token, code) = inner.auth.invite(now);
        let ts_url = inner.origin.clone();
        inner.auth.mark_pairing(true, false, false);
        if ts_url.is_some() {
            inner.auth.mark_pairing_tailscale(true);
        }
        let computer = inner
            .tailscale
            .hostname
            .clone()
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .unwrap_or_else(|| "VelumCode Desktop".into());
        (token, code, ts_url, computer)
    };
    if let Some(app) = &state.app {
        publish(app, &state.core);
    }
    Ok(Json(json!({
        "computer": computer,
        "usb_url": usb::ORIGIN,
        "tailscale_url": tailscale_url,
        "invitation": token,
        "code": code,
    })))
}

#[derive(Deserialize)]
struct Claim {
    invitation: String,
    claim: String,
    name: String,
}
async fn claim(State(state): State<WebState>, Json(body): Json<Claim>) -> ApiResult {
    let pending = {
        let mut inner = state
            .core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !inner
            .auth
            .pairing
            .as_ref()
            .is_some_and(|pair| state.transport.allows_pairing(pair))
        {
            return Err(bad(
                "Start pairing again using this connection on your desktop.",
            ));
        }
        inner
            .auth
            .claim(
                &body.invitation,
                &body.claim,
                &body.name,
                remote_auth::now(),
            )
            .map_err(bad)?
    };
    if let Some(app) = &state.app {
        publish(app, &state.core);
    }
    Ok(Json(json!({"pending": pending})))
}

#[derive(Deserialize)]
struct Finish {
    claim: String,
}
async fn finish(
    State(state): State<WebState>,
    Json(body): Json<Finish>,
) -> Result<Response, ApiError> {
    let mut inner = state
        .core
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !inner
        .auth
        .pairing
        .as_ref()
        .is_some_and(|pair| state.transport.allows_pairing(pair))
    {
        return Err(bad(
            "Start pairing again using this connection on your desktop.",
        ));
    }
    let paired = inner
        .auth
        .finish(&body.claim, remote_auth::now())
        .map_err(bad)?;
    let Some((device, token)) = paired else {
        return Ok(Json(
            json!({"status": "pending", "pending": inner.auth.pending(remote_auth::now())}),
        )
        .into_response());
    };
    let mut response = Json(json!({
        "status": "paired",
        "device": device.public(),
        "token": token,
    }))
    .into_response();
    response.headers_mut().insert(
        "set-cookie",
        HeaderValue::from_str(
            &state.cookie(
                &token,
                device
                    .effective_expires_at()
                    .saturating_sub(remote_auth::now()),
            ),
        )
        .map_err(|_| bad("Invalid login."))?,
    );
    drop(inner);
    if let Some(app) = &state.app {
        publish(app, &state.core);
    }
    Ok(response)
}

async fn logout(State(state): State<WebState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let device = authenticate(&state, &headers, false)?;
    {
        let mut inner = state
            .core
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.auth.saved.devices.retain(|d| d.id != device.id);
        state.core.persist(&inner.auth.saved).map_err(bad)?;
    }
    if let Some(app) = &state.app {
        publish(app, &state.core);
    }
    let mut response = Json(json!({"ok":true})).into_response();
    response.headers_mut().insert(
        "set-cookie",
        HeaderValue::from_str(&state.cookie("", 0)).map_err(|_| bad("Invalid login."))?,
    );
    Ok(response)
}

async fn sessions(State(state): State<WebState>, headers: HeaderMap) -> ApiResult {
    authenticate(&state, &headers, false)?;
    let app = state
        .app
        .as_ref()
        .ok_or_else(|| bad("Desktop unavailable."))?;
    Ok(Json(
        json!({"sessions": app.state::<SessionLog>().summaries()}),
    ))
}

mod handlers;
mod lifecycle;
mod paths;
use handlers::*;
pub use lifecycle::*;
use paths::*;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod qr_matrix_tests {
    use super::build_invitation;

    #[test]
    fn invitation_contains_consistent_qr_matrix_and_svg() {
        let inv = build_invitation(
            "https://workstation.tail1234.ts.net:8443/#pair=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            "482910".into(),
            1_900_000_000,
        )
        .expect("build QR invitation");
        assert!(inv.qr_size >= 21);
        assert_eq!(inv.qr_modules.len(), inv.qr_size * inv.qr_size);
        assert!(inv.qr_modules.iter().any(|&m| m));
        assert!(inv.qr_modules.iter().any(|&m| !m));
        assert!(inv.svg.contains("<svg"));
        assert_eq!(inv.code, "482910");
        assert_eq!(inv.expires_at, 1_900_000_000);
    }
}
