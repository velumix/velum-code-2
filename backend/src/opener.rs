//! Opens paths and URLs with the operating system's handler — the slice
//! of `tauri-plugin-opener` the backend used. Windows goes through
//! `ShellExecuteW` so files, folders, and URLs all get their default
//! verb; other platforms shell out to `open` / `xdg-open`.

#[cfg(windows)]
pub fn open_path(path: &str) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };
    let verb = wide("open");
    let target = wide(path);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 signal success for ShellExecute.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(format!(
            "Could not open {path} (ShellExecute error {}).",
            result.0 as usize
        ))
    }
}

#[cfg(target_os = "macos")]
pub fn open_path(path: &str) -> Result<(), String> {
    std::process::Command::new("open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn open_path(path: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(not(any(windows, unix)))]
pub fn open_path(_path: &str) -> Result<(), String> {
    Err("Opening paths is not supported on this platform.".into())
}
