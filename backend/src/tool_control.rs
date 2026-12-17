//! Browser previews use an isolated Chromium profile. Native access is a
//! separate opt-in capability. Helpers accept JSON over stdin, never shell
//! interpolation or executable code from a page outside the CDP evaluator.
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn hidden(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
}
fn helper(command: Command, input: &Value) -> Result<Value, String> {
    helper_timeout(command, input, Duration::from_secs(25))
}
fn helper_timeout(mut command: Command, input: &Value, timeout: Duration) -> Result<Value, String> {
    hidden(&mut command);
    let mut child=command.spawn().map_err(|_|"The control helper could not start. Check Node/PowerShell installation and Windows application policy.")?;
    let bytes = serde_json::to_vec(input)
        .map_err(|error| format!("Could not encode the control helper input: {error}"))?;
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("The control helper input closed.".into());
    };
    if stdin.write_all(&bytes).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("The control helper input closed.".into());
    }
    drop(stdin);
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("The control helper output could not be read.".into());
    };
    let out = std::thread::spawn(move || {
        let mut bytes = vec![];
        let _ = Read::by_ref(&mut stdout)
            .take(12 * 1024 * 1024)
            .read_to_end(&mut bytes);
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = vec![];
        let _ = Read::by_ref(&mut stderr).take(8192).read_to_end(&mut bytes);
        bytes
    });
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Err(_) => break None,
            _ => {}
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            timed_out = true;
            break None;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    let bytes = out.join().unwrap_or_default();
    let errors = err.join().unwrap_or_default();
    #[cfg(test)]
    if !errors.is_empty() || !status.as_ref().is_some_and(|s| s.success()) {
        eprintln!(
            "Control fixture helper: {}",
            String::from_utf8_lossy(&errors)
        );
    }
    #[cfg(not(test))]
    let _ = errors;
    if timed_out {
        return Err(format!(
            "The control operation timed out after {} seconds.",
            timeout.as_secs()
        ));
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
        "Control helper failed or was blocked by Windows policy. No valid response was returned."
    })?;
    if let Some(error) = value["error"].as_str() {
        return Err(error.chars().take(400).collect());
    }
    if !status.is_some_and(|s| s.success()) {
        return Err("Control helper exited unsuccessfully.".into());
    }
    Ok(value)
}
fn chromium_candidates() -> Vec<PathBuf> {
    let roots: Vec<_> = ["PROGRAMFILES(X86)", "PROGRAMFILES", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    [
        "BraveSoftware/Brave-Browser/Application/brave.exe",
        "Microsoft/Edge/Application/msedge.exe",
        "Google/Chrome/Application/chrome.exe",
    ]
    .into_iter()
    .filter_map(|relative| {
        roots
            .iter()
            .map(|root| root.join(relative))
            .find(|p| p.is_file())
    })
    .collect()
}
fn node() -> Option<PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|v| std::env::split_paths(&v).collect::<Vec<_>>())
        .map(|p| p.join(if cfg!(windows) { "node.exe" } else { "node" }))
        .find(|p| p.is_file())
}
pub fn browser_available() -> bool {
    cfg!(windows) && !chromium_candidates().is_empty() && node().is_some()
}

fn clean_profile(profile: &std::path::Path) {
    let Ok(base) = std::fs::canonicalize(std::env::temp_dir()) else {
        return;
    };
    let started = Instant::now();
    loop {
        // Revalidate before every recursive removal, including retries after a
        // Windows sharing violation or a briefly open antivirus reader.
        let Ok(target) = std::fs::canonicalize(profile) else {
            return;
        };
        if target.parent() != Some(base.as_path())
            || !target
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("velum-browser-"))
            || !std::fs::symlink_metadata(profile)
                .is_ok_and(|m| !crate::workspace_tools::linked(&m))
        {
            return;
        }
        match std::fs::remove_dir_all(target) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if started.elapsed() >= Duration::from_secs(2) => return,
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

pub struct Browser {
    child: Option<crate::child_process::Child>,
    profile: PathBuf,
    endpoint: String,
    node: PathBuf,
}
impl Browser {
    /// Dedicated persistent Velum profile: logins/cookies survive across
    /// turns and restarts, never the user's daily browser profile.
    /// `VELUM_BROWSER_PROFILE` (and the test-only thread-local override)
    /// overrides it for hermetic tests.
    fn browser_profile() -> Result<PathBuf, String> {
        #[cfg(test)]
        if let Some(profile) = TEST_BROWSER_PROFILE.with(|cell| cell.borrow().clone()) {
            std::fs::create_dir_all(&profile)
                .map_err(|_| "Cannot create the test browser profile.")?;
            return Ok(profile);
        }
        if let Ok(override_dir) = std::env::var("VELUM_BROWSER_PROFILE") {
            let profile = PathBuf::from(override_dir);
            std::fs::create_dir_all(&profile)
                .map_err(|_| "Cannot create the test browser profile.")?;
            return Ok(profile);
        }
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let profile = base.join("Velum Code").join("browser-profile");
        std::fs::create_dir_all(&profile)
            .map_err(|_| "Cannot create the Velum browser profile.")?;
        Ok(profile)
    }
    /// Keep the headed browser alive between turns; restart it when the
    /// user (or a crash) closed it.
    pub fn is_alive(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => child.try_wait().ok().flatten().is_none(),
            None => false,
        }
    }
    pub fn start() -> Result<Self, String> {
        let candidates = chromium_candidates();
        if candidates.is_empty() {
            return Err(
                "Install Brave, Microsoft Edge or Google Chrome for the headed browser.".into(),
            );
        }
        let node = node().ok_or("Node.js 22 or newer is required for the headed browser.")?;
        let mut version = Command::new(&node);
        version.arg("--version");
        hidden(&mut version);
        let output = version
            .output()
            .map_err(|_| "Cannot read Node.js version.")?;
        let major = String::from_utf8_lossy(&output.stdout)
            .trim()
            .trim_start_matches('v')
            .split('.')
            .next()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        if major < 22 {
            return Err(
                "Browser previews require Node.js 22 or newer (built-in WebSocket).".into(),
            );
        }
        Self::start_candidates(&candidates, node)
    }
    fn start_candidates(candidates: &[PathBuf], node: PathBuf) -> Result<Self, String> {
        // Two executable attempts plus a bounded browser operation fit
        // within the existing 40-second MCP transport timeout.
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(350))
            .build()
            .map_err(|_| "Cannot check headed browser readiness.")?;
        let mut failures = vec![];
        for executable in candidates.iter().take(2) {
            match Self::start_one(executable, &node, &client) {
                Ok(browser) => return Ok(browser),
                Err(reason) => {
                    let name = executable.file_name().unwrap_or_default().to_string_lossy();
                    failures.push(format!("{name}: {reason}"));
                }
            }
        }
        Err(format!("Headed browser startup failed ({}). Check browser updates and Windows application policy.", failures.join("; ")))
    }
    fn start_one(
        executable: &std::path::Path,
        node: &std::path::Path,
        client: &reqwest::blocking::Client,
    ) -> Result<Self, String> {
        let profile = Self::browser_profile()?;
        let mut command = Command::new(executable);
        command
            .args([
                "--remote-debugging-port=0",
                "--remote-debugging-address=127.0.0.1",
                "--no-first-run",
                "--no-default-browser-check",
                "--window-size=1280,900",
            ])
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank");
        hidden(&mut command);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = match crate::child_process::Child::spawn(&mut command) {
            Ok(child) => child,
            Err(_) => {
                let _ = std::fs::remove_dir(&profile);
                return Err("process could not be launched".into());
            }
        };
        let started = Instant::now();
        let readiness = loop {
            if let Ok(data) = std::fs::read_to_string(profile.join("DevToolsActivePort")) {
                if let Some(endpoint) = ready_endpoint(client, &data) {
                    break Ok(endpoint);
                }
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    break Err(format!(
                        "process exited before its debug endpoint was ready (code {})",
                        status
                            .code()
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "unavailable".into())
                    ))
                }
                Err(_) => break Err("process status could not be checked".to_string()),
                _ => {}
            }
            if started.elapsed() > Duration::from_secs(9) {
                break Err("debug endpoint was not ready within 9 seconds".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let endpoint = match readiness {
            Ok(endpoint) => endpoint,
            Err(reason) => {
                // Close the owned job/group before deleting the profile. A
                // browser descendant can outlive the direct process otherwise.
                drop(child);
                clean_profile(&profile);
                return Err(reason);
            }
        };
        Ok(Self {
            child: Some(child),
            profile,
            endpoint,
            node: node.to_path_buf(),
        })
    }
    pub fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        let mut command = Command::new(&self.node);
        command.arg("-e").arg(include_str!("tool-browser.cjs"));
        helper_timeout(
            command,
            &json!({"endpoint":self.endpoint,"tool":name,"args":args}),
            Duration::from_secs(20),
        )
    }
}
fn ready_endpoint(client: &reqwest::blocking::Client, data: &str) -> Option<String> {
    let mut lines = data.lines();
    let port = lines.next()?.parse::<u16>().ok().filter(|p| *p > 0)?;
    let path = lines.next()?.trim();
    if !path.starts_with("/devtools/browser/") {
        return None;
    }
    let endpoint = format!("http://127.0.0.1:{port}");
    let body = client
        .get(format!("{endpoint}/json/version"))
        .send()
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .ok()?;
    let value: Value = serde_json::from_str(&body).ok()?;
    let socket = reqwest::Url::parse(value["webSocketDebuggerUrl"].as_str()?).ok()?;
    (socket.scheme() == "ws"
        && socket.host_str() == Some("127.0.0.1")
        && socket.port() == Some(port)
        && socket.path() == path
        && socket.username().is_empty()
        && socket.password().is_none())
    .then_some(endpoint)
}
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.call("browser_close", &json!({}));
        if let Some(mut child) = self.child.take() {
            // Give Browser.close a short chance to finish its profile writes.
            // Dropping the job then stops every owned descendant and reaps the
            // direct child even if the browser did not close cooperatively.
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(500) {
                match child.try_wait() {
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    _ => break,
                }
            }
            drop(child);
        }
        // This path was created here from a fixed prefix + UUID. Never remove
        // the user's browser profile or a tool-supplied path.
        clean_profile(&self.profile);
    }
}

#[cfg(windows)]
fn native_windows_fast() -> Result<Value, String> {
    use windows::core::{BOOL, PWSTR};
    use windows::Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT},
        System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        },
    };

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<HWND>);
        if list.len() >= 80 {
            return BOOL(0);
        }
        if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len > 0 {
                list.push(hwnd);
            }
        }
        BOOL(1)
    }

    unsafe {
        let mut hwnds: Vec<HWND> = Vec::with_capacity(32);
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut hwnds as *mut Vec<HWND> as isize),
        );
        let fg = GetForegroundWindow();
        let mut items = Vec::with_capacity(hwnds.len());
        for hwnd in hwnds {
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err() {
                continue;
            }
            let mut title_buf = [0u16; 256];
            let title_len = GetWindowTextW(hwnd, &mut title_buf) as usize;
            let title = String::from_utf16_lossy(&title_buf[..title_len]);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let process = if pid != 0 {
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                    .ok()
                    .map(|handle| {
                        let mut path_buf = [0u16; 512];
                        let mut len = path_buf.len() as u32;
                        let name = if QueryFullProcessImageNameW(
                            handle,
                            PROCESS_NAME_WIN32,
                            PWSTR(path_buf.as_mut_ptr()),
                            &mut len,
                        )
                        .is_ok()
                        {
                            let full = String::from_utf16_lossy(&path_buf[..len as usize]);
                            std::path::Path::new(&full)
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        } else {
                            String::new()
                        };
                        let _ = CloseHandle(handle);
                        name
                    })
                    .unwrap_or_default()
            } else {
                String::new()
            };
            items.push(json!({
                "window_id": (hwnd.0 as usize).to_string(),
                "title": title,
                "process": process,
                "foreground": hwnd == fg,
                "width": rect.right - rect.left,
                "height": rect.bottom - rect.top
            }));
        }
        Ok(json!({ "windows": items }))
    }
}

pub fn native(name: &str, args: &Value) -> Result<Value, String> {
    if !cfg!(windows) {
        return Err("Native window controls are available on Windows only.".into());
    }
    #[cfg(windows)]
    if name == "native_windows" {
        return native_windows_fast();
    }
    if matches!(name, "native_snapshot" | "native_agent_action") {
        let executable =
            std::env::current_exe().map_err(|_| "Cannot locate the desktop helper.")?;
        let mut command = Command::new(executable);
        command.arg("--velum-desktop-agent");
        return helper(command, &json!({"tool":name,"args":args}));
    }
    let mut command = Command::new("powershell.exe");
    let script = include_str!("tool-native.ps1");
    #[cfg(test)]
    let script = script.replace("# Do not return raw PowerShell errors", "[Console]::Error.WriteLine($_.Exception.Message + ' at line ' + $_.InvocationInfo.ScriptLineNumber)\n  # Do not return raw PowerShell errors");
    command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(script);
    helper(command, &json!({"tool":name,"args":args}))
}

#[cfg(test)]
thread_local! {
    static TEST_BROWSER_PROFILE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
#[path = "tool_control_tests.rs"]
mod tests;
