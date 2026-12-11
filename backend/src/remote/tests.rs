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
async fn body(response: Response) -> Value {
    serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 100_000)
            .await
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn private_data_requires_pairing_and_never_returns_credential_hash() {
    let (state, token) = fixture(true);
    for path in [
        "/api/me",
        "/api/sessions",
        "/api/sessions/one",
        "/api/sessions/one/diagnostics",
        "/api/events",
    ] {
        assert_eq!(
            router(state.clone())
                .oneshot(request(path, None, None))
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let response = router(state)
        .oneshot(request("/api/me", Some(&token), None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let value = body(response).await;
    assert!(value["device"].get("credential_hash").is_none());
    assert_eq!(value["device"]["name"], "Test phone");
}
#[tokio::test]
async fn host_origin_and_csrf_header_are_required() {
    let (state, token) = fixture(true);
    let mut evil = request("/api/me", Some(&token), None);
    evil.headers_mut()
        .insert("host", HeaderValue::from_static("attacker.example"));
    assert_eq!(
        router(state.clone()).oneshot(evil).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut evil = request("/api/logout", Some(&token), Some(json!({})));
    evil.headers_mut().insert(
        "origin",
        HeaderValue::from_static("https://attacker.example"),
    );
    assert_eq!(
        router(state.clone()).oneshot(evil).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut evil = request("/api/logout", Some(&token), Some(json!({})));
    evil.headers_mut().remove("x-muse-request");
    assert_eq!(
        router(state).oneshot(evil).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}
#[tokio::test]
async fn read_only_devices_cannot_send_or_stop_and_extra_controls_are_rejected() {
    let (state, token) = fixture(false);
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/options",
                Some(&token),
                Some(json!({"model":"test","reasoning":"high"}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request("/api/providers/codex/models", None, None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/options",
                Some(&token),
                Some(json!({"model":"test","reasoning":"high","yolo":true}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/send",
                Some(&token),
                Some(json!({"prompt":"hello"}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/stop",
                Some(&token),
                Some(json!({}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/send",
                Some(&token),
                Some(json!({"prompt":"hello","yolo":true}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/permissions",
                Some(&token),
                Some(json!({"yolo":true}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/permissions",
                Some(&token),
                Some(json!({"yolo":true,"extra":1}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/attach",
                Some(&token),
                Some(json!({"name":"pic.png","data_base64":"data:image/png;base64,AA=="}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request("/api/projects", None, None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/new",
                Some(&token),
                Some(json!({"workspace":"C:\\project","provider":"muse"}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/new",
                Some(&token),
                Some(json!({"workspace":"C:\\project","yolo":true}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request("/api/providers/auth", None, None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/providers/auth/action",
                Some(&token),
                Some(json!({"action":"claude_logout"}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/providers/auth/action",
                Some(&token),
                Some(json!({"action":"claude_logout","extra":1}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        router(state.clone())
            .oneshot(request(
                "/api/sessions/one/close",
                Some(&token),
                Some(json!({}))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for (path, payload, expected) in [
        (
            "/api/sessions/one/git/action",
            json!({"action":"stage_all"}),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/sessions/one/git/action",
            json!({"action":"stage_all","extra":true}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/api/sessions/one/terminal",
            json!({"action":"open"}),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/sessions/one/terminal",
            json!({"action":"write","data":"ls","extra":1}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/api/sessions/one/skills",
            json!({"action":"select","skill_ids":[]}),
            StatusCode::FORBIDDEN,
        ),
        ("/api/swarm/enable", json!({}), StatusCode::FORBIDDEN),
        (
            "/api/updates",
            json!({"action":"check"}),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/updates",
            json!({"action":"check","extra":1}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(
            router(state.clone())
                .oneshot(request(path, Some(&token), Some(payload)))
                .await
                .unwrap()
                .status(),
            expected,
            "failed security check for {path}"
        );
    }
    assert_eq!(
        router(state)
            .oneshot(request("/api/updates", None, None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
}
#[tokio::test]
async fn queue_api_requires_pairing_control_and_rejects_permission_overrides() {
    let (state, token) = fixture(false);
    for (payload, auth, expected) in [
        (json!({"action":"load"}), None, StatusCode::UNAUTHORIZED),
        (
            json!({"action":"resume"}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"pause"}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"clear"}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"remove","message_id":"one"}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"edit","message_id":"one","prompt":"Changed"}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"resume","yolo":true}),
            Some(token.as_str()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"action":"load","workspace":"C:\\elsewhere"}),
            Some(token.as_str()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(
            router(state.clone())
                .oneshot(request("/api/sessions/one/queue", auth, Some(payload)))
                .await
                .unwrap()
                .status(),
            expected
        );
    }
}
#[tokio::test]
async fn kanban_api_requires_pairing_control_and_fixed_workspace() {
    let (state, token) = fixture(false);
    for (body, auth, expected) in [
        (json!({"action":"load"}), None, StatusCode::UNAUTHORIZED),
        (
            json!({"action":"delete","id":"card","revision":0}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"restore","id":"card","revision":0}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"purge","id":"card","revision":0}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"move","id":"card","column":"done","before":null,"revision":0}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"load","workspace":"C:\\elsewhere"}),
            Some(token.as_str()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(
            router(state.clone())
                .oneshot(request("/api/sessions/one/kanban", auth, Some(body)))
                .await
                .unwrap()
                .status(),
            expected
        );
    }
}
#[tokio::test]
async fn bot_and_schedule_controls_require_pairing_and_write_access() {
    let (state, token) = fixture(false);
    for (path, payload, auth, expected) in [
        (
            "/api/bots",
            json!({"action":"list"}),
            None,
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/api/bots",
            json!({"action":"delete","id":"bot","revision":"r1"}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/sessions/one/bots/bot/chat",
            json!({}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/sessions/one/bots/bot/memory",
            json!({"action":"list","query":""}),
            None,
            StatusCode::UNAUTHORIZED,
        ),
        (
            "/api/sessions/one/bots/bot/memory",
            json!({"action":"configure","settings":{"enabled":false,"capture":"manual","budget_bytes":1000}}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/sessions/one/automation",
            json!({"action":"run","id":"job"}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/sessions/one/automation",
            json!({"action":"configure","enabled":true}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/sessions/one/automation",
            json!({"action":"list","workspace":"C:\\elsewhere"}),
            Some(token.as_str()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(
            router(state.clone())
                .oneshot(request(path, auth, Some(payload)))
                .await
                .unwrap()
                .status(),
            expected,
            "{path}"
        );
    }
}
#[test]
fn run_history_keeps_its_workspace_after_a_task_is_unassigned() {
    let mut view = json!({"jobs":[{"id":"existing","workspace":"alpha"},{"id":"foreign","workspace":"beta"}],"runs":[{"id":"removed-task","job_id":"removed","workspace":"alpha"},{"id":"legacy","job_id":"existing"},{"id":"foreign","job_id":"foreign","workspace":"beta"},{"id":"unknown","job_id":"removed"}]});
    filter_automation_workspace(&mut view, "alpha");
    assert_eq!(view["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(
        view["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["removed-task", "legacy"]
    );
}
#[tokio::test]
async fn memory_api_requires_pairing_control_and_fixed_workspace() {
    let (state, token) = fixture(false);
    for (body, auth, expected) in [
        (json!({"action":"list"}), None, StatusCode::UNAUTHORIZED),
        (
            json!({"action":"delete","id":"test","revision":"r1"}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"configure","settings":{"enabled":false,"capture":"manual","budget_bytes":1000}}),
            Some(token.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"action":"list","workspace":"C:\\elsewhere"}),
            Some(token.as_str()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(
            router(state.clone())
                .oneshot(request("/api/sessions/one/memory", auth, Some(body)))
                .await
                .unwrap()
                .status(),
            expected
        );
    }
}
#[tokio::test]
async fn pairing_cookie_needs_desktop_approval_and_revocation_is_immediate() {
    let (state, _) = fixture(true);
    let claim = remote_auth::secret();
    let (invitation, code) = state
        .core
        .inner
        .lock()
        .unwrap()
        .auth
        .invite(remote_auth::now());
    let response = router(state.clone())
        .oneshot(request(
            "/api/pair/claim",
            None,
            Some(json!({"invitation":invitation,"claim":claim,"name":"My phone"})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = router(state.clone())
        .oneshot(request(
            "/api/pair/finish",
            None,
            Some(json!({"claim":claim})),
        ))
        .await
        .unwrap();
    assert!(response.headers().get("set-cookie").is_none());
    assert_eq!(body(response).await["pending"]["code"], code);
    state
        .core
        .inner
        .lock()
        .unwrap()
        .auth
        .approve(&code, true, remote_auth::now())
        .unwrap();
    let response = router(state.clone())
        .oneshot(request(
            "/api/pair/finish",
            None,
            Some(json!({"claim":claim})),
        ))
        .await
        .unwrap();
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(cookie.contains("HttpOnly; Secure; SameSite=Strict"));
    let token = cookie.split(';').next().unwrap().split_once('=').unwrap().1;
    assert_eq!(
        router(state.clone())
            .oneshot(request("/api/me", Some(token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    state.core.inner.lock().unwrap().auth.saved.devices.clear();
    assert_eq!(
        router(state.clone())
            .oneshot(request("/api/me", Some(token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = router(state)
        .oneshot(request(
            "/api/pair/finish",
            None,
            Some(json!({"claim":claim})),
        ))
        .await
        .unwrap();
    assert!(response.headers().get("set-cookie").is_none());
}
#[tokio::test]
async fn disabling_remote_access_blocks_existing_cookies_and_path_traversal() {
    let (state, token) = fixture(true);
    for path in [
        "/index.html",
        "/assets/../../remote.json",
        "/api/agent_send",
        "/src/main.tsx",
    ] {
        assert_eq!(
            router(state.clone())
                .oneshot(request(path, Some(&token), None))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    state.core.inner.lock().unwrap().origin = None;
    assert_eq!(
        router(state)
            .oneshot(request("/api/me", Some(&token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

fn usb_request(path: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut req = request(path, None, body);
    req.headers_mut()
        .insert("host", HeaderValue::from_static("127.0.0.1:43827"));
    if req.method() == Method::POST {
        req.headers_mut()
            .insert("origin", HeaderValue::from_static(usb::ORIGIN));
    }
    if let Some(token) = token {
        req.headers_mut().insert(
            "cookie",
            HeaderValue::from_str(&format!("{USB_COOKIE}={token}")).unwrap(),
        );
    }
    req
}

#[tokio::test]
async fn usb_pairing_requires_approval_and_credentials_cannot_cross_transports() {
    let (tailnet, tail_token) = fixture(true);
    let mut cable = tailnet.clone();
    cable.transport = Transport::Usb;
    let (stop, _stopped) = oneshot::channel();
    let claim_token = remote_auth::secret();
    let (invitation, code) = {
        let mut inner = cable.core.inner.lock().unwrap();
        inner.usb = Some(UsbLink {
            device: usb::Device {
                serial: "TEST".into(),
                name: "Test USB phone".into(),
                authorized: true,
            },
            _stop: stop,
        });
        let invitation = inner.auth.invite(remote_auth::now());
        inner.auth.mark_pairing(true, false, false);
        invitation
    };
    let claim_body = json!({"invitation": invitation, "claim": claim_token, "name": "USB phone"});
    assert_eq!(
        router(tailnet.clone())
            .oneshot(request("/api/pair/claim", None, Some(claim_body.clone())))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        router(cable.clone())
            .oneshot(usb_request("/api/pair/claim", None, Some(claim_body)))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let pending = router(cable.clone())
        .oneshot(usb_request(
            "/api/pair/finish",
            None,
            Some(json!({"claim": claim_token})),
        ))
        .await
        .unwrap();
    assert!(pending.headers().get("set-cookie").is_none());
    assert_eq!(body(pending).await["pending"]["code"], code);
    cable
        .core
        .inner
        .lock()
        .unwrap()
        .auth
        .approve(&code, true, remote_auth::now())
        .unwrap();
    let paired = router(cable.clone())
        .oneshot(usb_request(
            "/api/pair/finish",
            None,
            Some(json!({"claim": claim_token})),
        ))
        .await
        .unwrap();
    let cookie = paired.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.starts_with("muse-usb="));
    assert!(cookie.contains("HttpOnly; SameSite=Strict"));
    assert!(!cookie.contains("Secure")); // HTTP exists only inside authorized ADB forwarding.
    let usb_token = cookie.split(';').next().unwrap().split_once('=').unwrap().1;
    assert_eq!(
        router(cable.clone())
            .oneshot(usb_request("/api/me", Some(usb_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        router(tailnet.clone())
            .oneshot(request("/api/me", Some(usb_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        router(cable.clone())
            .oneshot(usb_request("/api/me", Some(&tail_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let mut attack = usb_request("/api/logout", Some(usb_token), Some(json!({})));
    attack.headers_mut().insert(
        "origin",
        HeaderValue::from_static("http://attacker.example"),
    );
    assert_eq!(
        router(cable.clone())
            .oneshot(attack)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut attack = usb_request("/api/logout", Some(usb_token), Some(json!({})));
    attack.headers_mut().remove("x-muse-request");
    assert_eq!(
        router(cable.clone())
            .oneshot(attack)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    cable.core.inner.lock().unwrap().origin = None;
    assert_eq!(
        router(cable.clone())
            .oneshot(usb_request("/api/me", Some(usb_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    take_usb(&cable.core);
    assert_eq!(
        router(cable)
            .oneshot(usb_request("/api/me", Some(usb_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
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
    lan_state
        .core
        .inner
        .lock()
        .unwrap()
        .auth
        .approve(&code, true, remote_auth::now())
        .unwrap();
    let paired = router(lan_state.clone())
        .oneshot(lan_request(
            "/api/pair/finish",
            None,
            Some(json!({"claim": claim_token})),
        ))
        .await
        .unwrap();
    let cookie = paired.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.starts_with("muse-lan="));
    assert!(cookie.contains("HttpOnly; SameSite=Strict"));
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

fn tunnel_request(
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> axum::http::Request<Body> {
    let mut req = if let Some(body) = body {
        axum::http::Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("content-type", "application/json")
            .header("origin", "https://quiet-river.trycloudflare.com")
            .header("x-muse-request", "1")
            .body(Body::from(body.to_string()))
            .unwrap()
    } else {
        axum::http::Request::builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .unwrap()
    };
    req.headers_mut().insert(
        "host",
        HeaderValue::from_static("quiet-river.trycloudflare.com"),
    );
    if let Some(token) = token {
        req.headers_mut().insert(
            "cookie",
            HeaderValue::from_str(&format!("{TUNNEL_COOKIE}={token}")).unwrap(),
        );
    }
    req
}

#[tokio::test]
async fn tunnel_pairing_and_credentials_are_isolated_from_other_transports() {
    let (tailnet, tail_token) = fixture(true);
    let mut tunnel_state = tailnet.clone();
    tunnel_state.transport = Transport::Tunnel;
    let (stop, _stopped) = oneshot::channel();
    let claim_token = remote_auth::secret();
    let (invitation, code) = {
        let mut inner = tunnel_state.core.inner.lock().unwrap();
        inner.tunnel = Some(TunnelLink {
            origin: "https://quiet-river.trycloudflare.com".into(),
            _stop: stop,
            process: None,
        });
        let invitation = inner.auth.invite(remote_auth::now());
        inner.auth.mark_pairing(false, false, true);
        invitation
    };
    let claim_body = json!({"invitation": invitation, "claim": claim_token, "name": "Phone on 5G"});
    assert_eq!(
        router(tailnet.clone())
            .oneshot(request("/api/pair/claim", None, Some(claim_body.clone())))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        router(tunnel_state.clone())
            .oneshot(tunnel_request("/api/pair/claim", None, Some(claim_body)))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    tunnel_state
        .core
        .inner
        .lock()
        .unwrap()
        .auth
        .approve(&code, true, remote_auth::now())
        .unwrap();
    let paired = router(tunnel_state.clone())
        .oneshot(tunnel_request(
            "/api/pair/finish",
            None,
            Some(json!({"claim": claim_token})),
        ))
        .await
        .unwrap();
    let cookie = paired.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.starts_with("__Host-velum-tunnel="));
    assert!(cookie.contains("HttpOnly; Secure; SameSite=Strict"));
    let tunnel_token = cookie.split(';').next().unwrap().split_once('=').unwrap().1;
    assert_eq!(
        router(tunnel_state.clone())
            .oneshot(tunnel_request("/api/me", Some(tunnel_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        router(tailnet)
            .oneshot(request("/api/me", Some(tunnel_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        router(tunnel_state.clone())
            .oneshot(tunnel_request("/api/me", Some(&tail_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    shutdown_tunnel(&tunnel_state.core);
    assert_eq!(
        router(tunnel_state)
            .oneshot(tunnel_request("/api/me", Some(tunnel_token), None))
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[test]
fn credential_parses_only_the_transport_cookie() {
    let mut headers = HeaderMap::new();
    assert_eq!(credential(&headers, Transport::Tailscale), None);
    headers.insert(
        "cookie",
        HeaderValue::from_static("other=1; muse-usb=usb-token; __Host-muse=tail-token"),
    );
    assert_eq!(
        credential(&headers, Transport::Tailscale),
        Some("tail-token")
    );
    assert_eq!(credential(&headers, Transport::Usb), Some("usb-token"));
    assert_eq!(credential(&headers, Transport::Lan), None);
}
