use super::*;
use axum::http::Request;
use tower::ServiceExt;

fn fixture(control: bool) -> (WebState, String) {
    let token = remote_auth::secret();
    let saved = Saved {
        enabled: true,
        lan_enabled: false,
        tunnel_enabled: false,
        devices: vec![Device {
            id: "phone".into(),
            name: "Test phone".into(),
            control,
            usb: false,
            lan: false,
            tunnel: false,
            tailscale: true,
            credential_hash: remote_auth::hash(&token),
            created_at: remote_auth::now(),
            expires_at: remote_auth::now() + 60,
        }],
    };
    let (changes, _) = watch::channel(0);
    let core = Arc::new(Core {
        inner: Mutex::new(Inner {
            auth: Auth::new(saved),
            origin: Some("https://desktop.test.ts.net:8443".into()),
            server: None,
            serve: None,
            tailscale: tailscale::Status::default(),
            error: None,
            usb: None,
            usb_paused: false,
            lan: None,
            lan_status: lan::Status::default(),
            lan_error: None,
            tunnel: None,
            tunnel_status: tunnel::Status::default(),
            tunnel_error: None,
            pushed_tunnel: None,
            pushed_usb: None,
        }),
        changes,
        operation: tokio::sync::Mutex::new(()),
        path: std::env::temp_dir().join(format!("muse-remote-test-{}.json", uuid::Uuid::new_v4())),
    });
    (
        WebState {
            core,
            app: None,
            transport: Transport::Tailscale,
        },
        token,
    )
}
fn request(path: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut request = Request::builder()
        .uri(path)
        .header("host", "desktop.test.ts.net:8443");
    if let Some(token) = token {
        request = request.header("cookie", format!("{COOKIE}={token}"));
    }
    if let Some(body) = body {
        request
            .method("POST")
            .header("origin", "https://desktop.test.ts.net:8443")
            .header("x-muse-request", "1")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    } else {
        request.body(Body::empty()).unwrap()
    }
}

fn lan_request(path: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut req = request(path, None, body);
    req.headers_mut()
        .insert("host", HeaderValue::from_static("10.0.0.160:43828"));
    if req.method() == Method::POST {
        req.headers_mut().insert(
            "origin",
            HeaderValue::from_static("http://10.0.0.160:43828"),
        );
    }
    if let Some(token) = token {
        req.headers_mut().insert(
            "cookie",
            HeaderValue::from_str(&format!("{LAN_COOKIE}={token}")).unwrap(),
        );
    }
    req
}

#[tokio::test]
async fn lan_pairing_and_credentials_are_isolated_from_tailscale_and_usb() {
    let (tailnet, tail_token) = fixture(true);
    let mut lan_state = tailnet.clone();
    lan_state.transport = Transport::Lan;
    let (stop, _stopped) = oneshot::channel();
    let claim_token = remote_auth::secret();
    let (invitation, code) = {
        let mut inner = lan_state.core.inner.lock().unwrap();
        let ip = std::net::Ipv4Addr::new(10, 0, 0, 160);
        inner.lan = Some(LanLink {
            ip,
            origin: lan::origin(ip),
            _stop: stop,
        });
        let invitation = inner.auth.invite(remote_auth::now());
        inner.auth.mark_pairing(false, true, false);
        invitation
    };
    let claim_body = json!({"invitation": invitation, "claim": claim_token, "name": "Wi-Fi phone"});
    assert_eq!(
        router(tailnet.clone())
            .oneshot(request("/api/pair/claim", None, Some(claim_body.clone())))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        router(lan_state.clone())
            .oneshot(lan_request("/api/pair/claim", None, Some(claim_body)))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    // LAN uses unencrypted HTTP, so full-control approval is rejected and only
    // short-lived view-only pairing is allowed.
    assert!(lan_state
        .core
        .inner
        .lock()
        .unwrap()
        .auth
        .approve(&code, true, remote_auth::now())
        .is_err());
    lan_state
        .core
        .inner
        .lock()
        .unwrap()
        .auth
        .approve(&code, false, remote_auth::now())
        .unwrap();
    let paired = router(lan_state.clone())
        .oneshot(lan_request(
            "/api/pair/finish",
            None,
            Some(json!({"claim": claim_token})),
        ))
        .await
        .unwrap();
    let cookie = paired.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(cookie.starts_with("muse-lan="));
    assert!(cookie.contains("HttpOnly; SameSite=Strict"));
    let max_age: u64 = cookie
        .split(';')
        .find_map(|part| part.trim().strip_prefix("Max-Age="))
        .unwrap()
        .parse()
        .unwrap();
    assert!(max_age <= remote_auth::LAN_DEVICE_SECONDS);
    let lan_token = cookie.split(';').next().unwrap().split_once('=').unwrap().1;
    assert_eq!(
        router(lan_state.clone())
            .oneshot(lan_request("/api/me", Some(lan_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        router(lan_state.clone())
            .oneshot(lan_request(
                "/api/sessions/one/send",
                Some(lan_token),
                Some(json!({"prompt": "hi"})),
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router(tailnet)
            .oneshot(request("/api/me", Some(lan_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        router(lan_state.clone())
            .oneshot(lan_request("/api/me", Some(&tail_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    shutdown_lan(&lan_state.core);
    assert_eq!(
        router(lan_state)
            .oneshot(lan_request("/api/me", Some(lan_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn real_tcp_listener_serves_embedded_phone_ui_and_enforces_auth() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (html_bytes, html_mime) = bundled_asset("remote.html").expect("embedded remote.html");
    assert_eq!(html_mime, "text/html; charset=utf-8");
    assert_eq!(html_bytes, EMBEDDED_REMOTE_HTML);
    assert!(String::from_utf8_lossy(&html_bytes).contains("/assets/remote.js"));
    let (js_bytes, js_mime) = bundled_asset("assets/remote.js").expect("embedded remote.js");
    assert_eq!(js_mime, "text/javascript; charset=utf-8");
    assert_eq!(js_bytes, EMBEDDED_REMOTE_JS);
    assert!(bundled_asset("../remote.html").is_none());
    assert!(bundled_asset("dist/remote.html").is_none());

    let (mut state, token) = fixture(false);
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    state.transport = Transport::Lan;
    {
        let mut inner = state.core.inner.lock().unwrap();
        inner.lan = Some(LanLink {
            ip: std::net::Ipv4Addr::LOCALHOST,
            origin: origin.clone(),
            _stop: oneshot::channel().0,
        });
        inner.auth.saved.devices[0].lan = true;
    }

    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let serve_state = state.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router(serve_state))
            .with_graceful_shutdown(async {
                let _ = stop_rx.await;
            })
            .await
            .unwrap();
    });

    async fn http_get(addr: std::net::SocketAddr, path: &str, cookie: Option<&str>) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        if let Some(c) = cookie {
            req.push_str(&format!("Cookie: {c}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        stream.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    let root_resp = http_get(addr, "/", None).await;
    assert!(root_resp.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(root_resp.contains("content-type: text/html; charset=utf-8"));
    assert!(root_resp.contains("content-security-policy:"));
    assert!(root_resp.contains("VelumCode Remote"));

    let js_resp = http_get(addr, "/assets/remote.js", None).await;
    assert!(js_resp.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(js_resp.contains("content-type: text/javascript; charset=utf-8"));

    let unauth = http_get(addr, "/api/me", None).await;
    assert!(unauth.starts_with("HTTP/1.1 401 Unauthorized\r\n"));

    let authed = http_get(addr, "/api/me", Some(&format!("{LAN_COOKIE}={token}"))).await;
    assert!(authed.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(authed.contains("\"Test phone\""));

    let _ = stop_tx.send(());
    server.await.unwrap();
}
