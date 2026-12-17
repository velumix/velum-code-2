use super::*;

// Explicit opt-in: this launches a dedicated browser window and exercises OS input.
// Never run against the user's everyday browser/profile.
#[test]
#[ignore = "requires Windows desktop, Brave/Edge/Chrome and Node 22+"]
fn browser_form_and_native_shortcuts() {
    let profile = std::env::temp_dir().join(format!("velum-browser-{}", uuid::Uuid::new_v4()));
    TEST_BROWSER_PROFILE.with(|p| *p.borrow_mut() = Some(profile.clone()));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_BROWSER_PROFILE.with(|p| *p.borrow_mut() = None);
        }
    }
    let _reset = Reset;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = stop.clone();
    let server = std::thread::spawn(move || {
        while !done.load(std::sync::atomic::Ordering::Relaxed) {
            if let Ok((mut stream, _)) = listener.accept() {
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut request = [0; 4096];
                let _ = stream.read(&mut request);
                let body = "<!doctype html><title>Velum computer use fixture</title><label for='name'>Full name</label><input id='name'><label for='country'>Country</label><select id='country'><option value='ca'>Canada</option><option value='gb'>United Kingdom</option></select><label><input id='agree' type='checkbox'>Agree</label><input id='locked' readonly><button id='save' onclick=\"document.querySelector('#result').textContent=document.querySelector('#name').value+'|'+document.querySelector('#country').value+'|'+document.querySelector('#agree').checked\">Save locally</button><p id='result'></p><div style='height:2500px'>Scroll fixture</div>";
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n{}", body.len(), body);
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    });
    struct Stop(
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        Option<std::thread::JoinHandle<()>>,
    );
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            self.1.take().unwrap().join().unwrap();
        }
    }
    let _stop = Stop(stop, Some(server));
    let mut browser = Browser::start().unwrap();
    let opened = browser.call("browser_open", &json!({"url":url})).unwrap();
    let tab = opened["tab_id"].as_str().unwrap();
    let mut snapshot = Value::Null;
    for _ in 0..30 {
        snapshot = browser
            .call("browser_snapshot", &json!({"tab_id":tab}))
            .unwrap();
        if snapshot["title"] == "Velum computer use fixture" {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(snapshot["title"], "Velum computer use fixture");
    assert!(snapshot["elements"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["selector"] == "#name" && e["label"] == "Full name"));
    for action in [
        json!({"action":"fill","selector":"#name","text":"Ada Lovelace"}),
        json!({"action":"select","selector":"#country","value":"gb"}),
        json!({"action":"check","selector":"#agree","checked":true}),
        json!({"action":"check","selector":"#agree","checked":true}),
        json!({"action":"click","selector":"#save"}),
    ] {
        let mut args = action;
        args["tab_id"] = json!(tab);
        assert_eq!(
            browser.call("browser_action", &args).unwrap()["performed"],
            true
        );
    }
    let result=browser.call("browser_action", &json!({"tab_id":tab,"action":"evaluate","expression":"document.querySelector('#result').textContent"})).unwrap();
    assert_eq!(result["result"], "\"Ada Lovelace|gb|true\"");
    assert!(browser
        .call(
            "browser_action",
            &json!({"tab_id":tab,"action":"fill","selector":"#locked","text":"no"})
        )
        .is_err());
    assert!(browser
        .call(
            "browser_action",
            &json!({"tab_id":tab,"action":"fill","selector":"input","text":"no"})
        )
        .is_err());
    let tabs = browser.call("browser_tabs", &json!({})).unwrap();
    assert!(tabs["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["tab_id"] == tab));
    let windows = native("native_windows", &json!({})).unwrap();
    let window = windows["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| {
            w["title"]
                .as_str()
                .unwrap_or("")
                .contains("Velum computer use fixture")
        })
        .expect("fixture window");
    let id = &window["window_id"];
    assert!(!window["process"].as_str().unwrap().is_empty());
    native(
        "native_input",
        &json!({"window_id":id,"action":"press","key":"L","modifiers":["Control"]}),
    )
    .unwrap();
    native(
        "native_input",
        &json!({"window_id":id,"action":"type","text":format!("{url}?native=verified")}),
    )
    .unwrap();
    native(
        "native_input",
        &json!({"window_id":id,"action":"press","key":"Enter"}),
    )
    .unwrap();
    for _ in 0..30 {
        snapshot = browser
            .call("browser_snapshot", &json!({"tab_id":tab}))
            .unwrap();
        if snapshot["url"]
            .as_str()
            .unwrap_or("")
            .contains("native=verified")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(snapshot["url"]
        .as_str()
        .unwrap()
        .contains("native=verified"));
    browser.call("browser_action", &json!({"tab_id":tab,"action":"evaluate","expression":"document.querySelector('#name').focus()"})).unwrap();
    native(
        "native_input",
        &json!({"window_id":id,"action":"type","text":"replace me"}),
    )
    .unwrap();
    native(
        "native_input",
        &json!({"window_id":id,"action":"press","key":"A","modifiers":["Control"]}),
    )
    .unwrap();
    native(
        "native_input",
        &json!({"window_id":id,"action":"type","text":"Zoë 東京"}),
    )
    .unwrap();
    let filled=browser.call("browser_action", &json!({"tab_id":tab,"action":"evaluate","expression":"document.querySelector('#name').value"})).unwrap();
    assert_eq!(filled["result"], "\"Zoë 東京\"");
    native(
        "native_input",
        &json!({"window_id":id,"action":"scroll","x":300,"y":300,"delta":-360}),
    )
    .unwrap();
    let mut scrolled = false;
    for _ in 0..20 {
        let result = browser
            .call(
                "browser_action",
                &json!({"tab_id":tab,"action":"evaluate","expression":"scrollY > 0"}),
            )
            .unwrap();
        if result["result"] == "true" {
            scrolled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(scrolled, "native wheel must scroll the fixture");
    let shot = native("native_screenshot", &json!({"window_id":id})).unwrap();
    assert!(shot["image_base64"].as_str().unwrap().starts_with("iVBOR"));
    drop(browser);
    assert!(!profile.exists(), "test profile must be cleaned");
}

#[cfg(windows)]
#[test]
fn native_windows_fast_rust_enumeration() {
    let started = Instant::now();
    let result = native("native_windows", &json!({})).expect("native_windows succeeds");
    let elapsed = started.elapsed();
    assert!(
        result["windows"].is_array(),
        "expected windows array: {result}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "native_windows should run in pure Rust without PowerShell startup overhead, took {elapsed:?}"
    );
}
