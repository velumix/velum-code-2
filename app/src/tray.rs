//! System tray icon and window show/hide for the GPUI shell.
//!
//! `tray-icon` needs a Win32 message loop on the thread that owns the icon,
//! so the icon lives on its own thread and talks to the UI over a channel.

use futures::channel::mpsc::UnboundedSender;

/// A request from the tray icon or its menu.
#[derive(Clone, Copy, Debug)]
pub enum Command {
    Open,
    Hide,
    Quit,
}

/// Keeps the tray thread alive; dropping it asks the thread to stop.
pub struct Tray {
    thread_id: u32,
}

impl Tray {
    pub fn is_active(&self) -> bool {
        self.thread_id != 0
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.thread_id != 0 {
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Starts the tray icon thread. Returns `None` if the icon couldn't be created.
pub fn spawn(sender: UnboundedSender<Command>) -> Option<Tray> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("velum-tray".into())
        .spawn(move || run(sender, ready_tx))
        .ok()?;
    let thread_id = ready_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap_or(0);
    (thread_id != 0).then_some(Tray { thread_id })
}

/// Registers the exact top-level GPUI window HWND so tray show/hide and
/// window controls always target the main window directly.
pub fn register_main_window(window: &gpui::Window) {
    #[cfg(windows)]
    {
        if let Some(hwnd) = hwnd_from_window(window) {
            MAIN_WINDOW.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// Minimizes the GPUI window directly (bypasses fragile Windows `WM_NCLBUTTON` hit-test).
pub fn minimize_window(window: &mut gpui::Window) {
    #[cfg(windows)]
    if let Some(hwnd) = hwnd_from_window(window).or_else(main_window) {
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindowAsync, SW_MINIMIZE};
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
        }
        return;
    }
    window.minimize_window();
}

/// Toggles between Maximized and Normal window state (GPUI's `zoom_window()` on
/// Windows only maximizes and never restores).
pub fn toggle_maximize_window(window: &mut gpui::Window) {
    #[cfg(windows)]
    if let Some(hwnd) = hwnd_from_window(window).or_else(main_window) {
        use windows::Win32::UI::WindowsAndMessaging::{
            IsZoomed, ShowWindowAsync, SW_MAXIMIZE, SW_RESTORE,
        };
        unsafe {
            let cmd = if IsZoomed(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_MAXIMIZE
            };
            let _ = ShowWindowAsync(hwnd, cmd);
        }
        return;
    }
    window.zoom_window();
}

/// Requests window close via `WM_CLOSE` so `on_window_should_close` (hide-to-tray
/// or exit) runs consistently with Alt+F4.
pub fn close_window(window: &mut gpui::Window) {
    #[cfg(windows)]
    if let Some(hwnd) = hwnd_from_window(window).or_else(main_window) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM::default(), LPARAM::default());
        }
        return;
    }
    window.remove_window();
}

#[cfg(windows)]
static MAIN_WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[cfg(windows)]
fn hwnd_from_window(window: &gpui::Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(windows::Win32::Foundation::HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Brings the shell window back from the tray.
pub fn show_main_window() {
    #[cfg(windows)]
    if let Some(hwnd) = main_window() {
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
        };
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Hides the shell window so the tray icon is the only way back.
pub fn hide_main_window() {
    #[cfg(windows)]
    if let Some(hwnd) = main_window() {
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

#[cfg(windows)]
fn main_window() -> Option<windows::Win32::Foundation::HWND> {
    use std::sync::atomic::Ordering;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
    };

    // The GPUI window is created once and lives for the whole process, so the
    // handle stays valid even while it is hidden.
    let cached = MAIN_WINDOW.load(Ordering::Relaxed);
    if cached != 0 {
        return Some(HWND(cached as *mut _));
    }

    struct Finder {
        pid: u32,
        found: Option<HWND>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let finder = unsafe { &mut *(lparam.0 as *mut Finder) };
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == finder.pid && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            finder.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut finder = Finder {
        pid: std::process::id(),
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(callback), LPARAM(&mut finder as *mut Finder as isize));
    }
    let hwnd = finder.found?;
    MAIN_WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
    Some(hwnd)
}

/// Appends a line to the file named by `VELUM_GPUI_LOG`, when set. The shell is
/// a GUI binary, so this is the only place its startup diagnostics can go.
struct Logger(Option<std::path::PathBuf>);

impl Logger {
    fn from_env() -> Self {
        Self(std::env::var_os("VELUM_GPUI_LOG").map(std::path::PathBuf::from))
    }

    fn log(&self, message: &str) {
        use std::io::Write as _;
        let Some(path) = &self.0 else {
            return;
        };
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{message}");
        }
    }
}

#[cfg(windows)]
fn run(sender: UnboundedSender<Command>, ready: std::sync::mpsc::Sender<u32>) {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, TranslateMessage, MSG,
    };

    let thread_id = unsafe { GetCurrentThreadId() };
    let log = Logger::from_env();

    let open = MenuItem::with_id("open", "Open Velum Code", true, None);
    let hide = MenuItem::with_id("hide", "Hide to Tray", true, None);
    let quit = MenuItem::with_id("quit", "Quit Velum Code", true, None);
    let separator = PredefinedMenuItem::separator();
    let menu = Menu::new();
    if let Err(error) = menu.append_items(&[&open, &hide, &separator, &quit]) {
        log.log(&format!("tray menu failed: {error}"));
        let _ = ready.send(0);
        return;
    }

    let menu_sender = sender.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let command = match event.id.0.as_str() {
            "open" => Some(Command::Open),
            "hide" => Some(Command::Hide),
            "quit" => Some(Command::Quit),
            _ => None,
        };
        if let Some(command) = command {
            let _ = menu_sender.unbounded_send(command);
        }
    }));

    let tray_sender = sender;
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = tray_sender.unbounded_send(Command::Open);
        }
    }));

    let icon = Icon::from_resource(1, None).or_else(|_| {
        Icon::from_path(
            concat!(env!("CARGO_MANIFEST_DIR"), "/assets/velum.ico"),
            None,
        )
    });
    let icon = match icon {
        Ok(icon) => icon,
        Err(error) => {
            log.log(&format!("tray icon failed: {error:?}"));
            let _ = ready.send(0);
            return;
        }
    };

    let tray = match TrayIconBuilder::new()
        .with_tooltip("Velum Code")
        .with_menu(Box::new(menu))
        .with_icon(icon)
        .build()
    {
        Ok(tray) => tray,
        Err(error) => {
            log.log(&format!("tray creation failed: {error}"));
            let _ = ready.send(0);
            return;
        }
    };

    let _ = ready.send(thread_id);
    log.log("tray icon created");

    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    drop(tray);
    log.log("tray thread stopped");
}

#[cfg(not(windows))]
fn run(_sender: UnboundedSender<Command>, ready: std::sync::mpsc::Sender<u32>) {
    let _ = ready.send(0);
}

#[cfg(not(windows))]
pub fn show_main_window() {}

#[cfg(not(windows))]
pub fn hide_main_window() {}
