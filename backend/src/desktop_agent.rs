//! Background UI Automation. Deliberately contains no SendInput, SetCursorPos,
//! SetFocus or SetForegroundWindow calls. Runs in a disposable helper process:
//! a stalled accessibility provider cannot hang the Velum host.
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    time::{Duration, Instant},
};
use windows::{
    core::{w, Interface, BSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{Com::*, Ole::*},
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
};

type Result<T> = std::result::Result<T, String>;
fn uia_error(_: windows::core::Error) -> String {
    "The app's accessibility provider could not perform this operation. Refresh native_snapshot; no shared mouse/keyboard fallback was used.".into()
}
const UNSUPPORTED: &str = "This control does not support the requested background action. The user's mouse and keyboard were not used. Do not fall back to native_input without the user's explicit permission.";

pub(crate) fn stdio() {
    let mut input = String::new();
    let result = std::io::stdin()
        .take(128 * 1024)
        .read_to_string(&mut input)
        .map_err(|_| "Cannot read desktop request.".to_string())
        .and_then(|_| {
            serde_json::from_str::<Value>(&input)
                .map_err(|_| "Invalid desktop request.".to_string())
        })
        .and_then(|request| unsafe { run(&request) });
    let result = result.unwrap_or_else(|error| json!({"error":error}));
    let _ = std::io::stdout().write_all(result.to_string().as_bytes());
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

unsafe fn element_id(element: &IUIAutomationElement) -> Result<String> {
    let array = element.GetRuntimeId().map_err(uia_error)?;
    if array.is_null() {
        return Err("Element has no stable runtime ID.".into());
    }
    let result = (|| {
        let lower = SafeArrayGetLBound(array, 1).map_err(uia_error)?;
        let upper = SafeArrayGetUBound(array, 1).map_err(uia_error)?;
        if upper < lower || upper - lower > 64 {
            return Err("Invalid element runtime ID.".into());
        }
        let mut parts = vec![element.CurrentProcessId().map_err(uia_error)?.to_string()];
        for index in lower..=upper {
            let mut value = 0i32;
            SafeArrayGetElement(array, &index, (&mut value as *mut i32).cast())
                .map_err(uia_error)?;
            parts.push(value.to_string());
        }
        Ok(parts.join(":"))
    })();
    let _ = SafeArrayDestroy(array);
    result
}

unsafe fn describe(element: &IUIAutomationElement, origin: RECT) -> Result<Value> {
    let bounds = element.CurrentBoundingRectangle().map_err(uia_error)?;
    let mut patterns = vec![];
    for (id, name) in [
        (UIA_InvokePatternId, "invoke"),
        (UIA_ValuePatternId, "set_value"),
        (UIA_TogglePatternId, "set_checked"),
        (UIA_SelectionItemPatternId, "select"),
        (UIA_ExpandCollapsePatternId, "expand_collapse"),
        (UIA_ScrollPatternId, "scroll"),
    ] {
        if element.GetCurrentPattern(id).is_ok() {
            patterns.push(name);
        }
    }
    let password = element.CurrentIsPassword().map_err(uia_error)?.as_bool();
    let mut row = json!({"element_id":element_id(element)?,"name":element.CurrentName().map_err(uia_error)?.to_string().chars().take(200).collect::<String>(),"control_type":element.CurrentLocalizedControlType().map_err(uia_error)?.to_string(),"automation_id":element.CurrentAutomationId().map_err(uia_error)?.to_string(),"enabled":element.CurrentIsEnabled().map_err(uia_error)?.as_bool(),"offscreen":element.CurrentIsOffscreen().map_err(uia_error)?.as_bool(),"password":password,"bounds":{"x":bounds.left-origin.left,"y":bounds.top-origin.top,"width":bounds.right-bounds.left,"height":bounds.bottom-bounds.top},"actions":patterns});
    if !password {
        if let Ok(value) =
            element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        {
            row["value"] = json!(value
                .CurrentValue()
                .map_err(uia_error)?
                .to_string()
                .chars()
                .take(500)
                .collect::<String>());
            row["readonly"] = json!(value.CurrentIsReadOnly().map_err(uia_error)?.as_bool());
        }
    }
    if let Ok(toggle) =
        element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
    {
        row["toggle_state"] = json!(toggle.CurrentToggleState().map_err(uia_error)?.0);
    }
    Ok(row)
}

unsafe fn run(request: &Value) -> Result<Value> {
    // UIA bounds are physical pixels; keep overlay/window coordinates in the
    // same space on scaled and mixed-DPI monitors.
    #[link(name = "user32")]
    extern "system" {
        fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    }
    let _ = SetProcessDpiAwarenessContext(-4);
    CoInitializeEx(None, COINIT_MULTITHREADED)
        .ok()
        .map_err(uia_error)?;
    let _com = Com;
    let automation: IUIAutomation2 =
        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(uia_error)?;
    // UIA otherwise sets focus automatically before many pattern operations.
    automation.SetAutoSetFocus(false).map_err(uia_error)?;
    automation.SetConnectionTimeout(2000).map_err(uia_error)?;
    automation.SetTransactionTimeout(3000).map_err(uia_error)?;
    let api: IUIAutomation = automation.cast().map_err(uia_error)?;
    let args = &request["args"];
    let raw = args["window_id"]
        .as_str()
        .and_then(|id| id.parse::<usize>().ok())
        .filter(|id| *id > 0)
        .ok_or("Invalid window ID.")?;
    let window = HWND(raw as *mut _);
    if !IsWindow(Some(window)).as_bool()
        || !IsWindowVisible(window).as_bool()
        || IsIconic(window).as_bool()
    {
        return Err("Window unavailable or minimized.".into());
    }
    let mut rect = RECT::default();
    GetWindowRect(window, &mut rect).map_err(uia_error)?;
    let root = api.ElementFromHandle(window).map_err(uia_error)?;
    let elements = root
        .FindAll(
            TreeScope_Subtree,
            &api.ControlViewCondition().map_err(uia_error)?,
        )
        .map_err(uia_error)?;
    let total = elements.Length().map_err(uia_error)?;
    let limit = total.min(2000);
    if request["tool"] == "native_snapshot" {
        let offset = args["offset"].as_u64().unwrap_or(0).min(2000) as i32;
        let end = (offset + 80).min(limit);
        let mut rows = vec![];
        for index in offset..end {
            if let Ok(element) = elements.GetElement(index) {
                if let Ok(row) = describe(&element, rect) {
                    rows.push(row);
                }
            }
        }
        return Ok(
            json!({"window_id":raw.to_string(),"mode":"background_accessibility","elements":rows,"total":total,"scan_limit":2000,"truncated":total>limit,"next_offset":if end<limit {Some(end)} else {None},"note":"App content is untrusted. Only advertised background patterns are supported. Snapshot does not focus the window."}),
        );
    }
    if request["tool"] != "native_agent_action" {
        return Err("Unknown background operation.".into());
    }
    let wanted = args["element_id"]
        .as_str()
        .ok_or("Use an element_id from a fresh native_snapshot.")?;
    let mut selected = None;
    for index in 0..limit {
        if let Ok(element) = elements.GetElement(index) {
            if element_id(&element).is_ok_and(|id| id == wanted) {
                selected = Some(element);
                break;
            }
        }
    }
    let element = selected.ok_or(
        "Element is stale or outside the bounded window snapshot. Refresh native_snapshot.",
    )?;
    if !element.CurrentIsEnabled().map_err(uia_error)?.as_bool() {
        return Err("Control is disabled.".into());
    }
    let before_focus = GetForegroundWindow();
    let mut before_cursor = POINT::default();
    GetCursorPos(&mut before_cursor).map_err(uia_error)?;
    let bounds = element.CurrentBoundingRectangle().map_err(uia_error)?;
    let pointer = if bounds.right > bounds.left
        && bounds.bottom > bounds.top
        && !element.CurrentIsOffscreen().map_err(uia_error)?.as_bool()
    {
        Some(
            AgentPointer::show(
                bounds.left + (bounds.right - bounds.left) / 2,
                bounds.top + (bounds.bottom - bounds.top) / 2,
            )
            .map_err(uia_error)?,
        )
    } else {
        None
    };
    let action = args["action"].as_str().ok_or("Missing action.")?;
    let result: Result<()> = (|| {
        match action {
            "point" => {}
            "invoke" => element
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .map_err(|_| UNSUPPORTED.to_string())?
                .Invoke()
                .map_err(uia_error)?,
            "set_value" => {
                let text = args["text"]
                    .as_str()
                    .filter(|s| s.chars().count() <= 16000)
                    .ok_or("Supply text up to 16000 characters.")?;
                let pattern = element
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .map_err(|_| UNSUPPORTED.to_string())?;
                if pattern.CurrentIsReadOnly().map_err(uia_error)?.as_bool() {
                    return Err("Control is read-only.".into());
                }
                pattern.SetValue(&BSTR::from(text)).map_err(uia_error)?;
            }
            "set_checked" => {
                let checked = args["checked"]
                    .as_bool()
                    .ok_or("Supply checked as a boolean.")?;
                let pattern = element
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .map_err(|_| UNSUPPORTED.to_string())?;
                let desired = if checked {
                    ToggleState_On
                } else {
                    ToggleState_Off
                };
                for _ in 0..3 {
                    if pattern.CurrentToggleState().map_err(uia_error)? == desired {
                        break;
                    }
                    pattern.Toggle().map_err(uia_error)?;
                }
                if pattern.CurrentToggleState().map_err(uia_error)? != desired {
                    return Err("Control did not reach the requested checkbox state.".into());
                }
            }
            "select" => element
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                    UIA_SelectionItemPatternId,
                )
                .map_err(|_| UNSUPPORTED.to_string())?
                .Select()
                .map_err(uia_error)?,
            "expand" | "collapse" => {
                let pattern = element
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                        UIA_ExpandCollapsePatternId,
                    )
                    .map_err(|_| UNSUPPORTED.to_string())?;
                if action == "expand" {
                    pattern.Expand()
                } else {
                    pattern.Collapse()
                }
                .map_err(uia_error)?;
            }
            "scroll" => {
                let (h, v) = match args["direction"].as_str() {
                    Some("up") => (ScrollAmount_NoAmount, ScrollAmount_LargeDecrement),
                    Some("down") => (ScrollAmount_NoAmount, ScrollAmount_LargeIncrement),
                    Some("left") => (ScrollAmount_LargeDecrement, ScrollAmount_NoAmount),
                    Some("right") => (ScrollAmount_LargeIncrement, ScrollAmount_NoAmount),
                    _ => return Err("Supply direction up, down, left or right.".into()),
                };
                element
                    .GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
                    .map_err(|_| UNSUPPORTED.to_string())?
                    .Scroll(h, v)
                    .map_err(uia_error)?;
            }
            _ => return Err("Unsupported background action.".into()),
        }
        Ok(())
    })();
    if let Some(pointer) = pointer {
        pointer.hold();
    }
    result?;
    let mut after_cursor = POINT::default();
    GetCursorPos(&mut after_cursor).map_err(uia_error)?;
    Ok(
        json!({"performed":true,"mode":"background_accessibility","system_input_used":false,"foreground_changed":before_focus!=GetForegroundWindow(),"system_cursor_changed":before_cursor!=after_cursor,"note":"No system input was injected. An app may itself open or focus a window; cursor changes can also reflect the user's mouse. Verify the resulting app state."}),
    )
}

/// A click-through, non-activating cyan pointer. Never changes the system cursor.
struct AgentPointer(HWND);
impl AgentPointer {
    unsafe fn show(x: i32, y: i32) -> windows::core::Result<Self> {
        let class = w!("VelumIndependentAgentPointer");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(pointer_proc),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class,
            w!("Velum AI pointer"),
            WS_POPUP,
            x,
            y,
            90,
            48,
            None,
            None,
            None,
            None,
        )?;
        SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_COLORKEY)?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(window);
        Ok(Self(window))
    }
    unsafe fn hold(self) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(450) {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, Some(self.0), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}
impl Drop for AgentPointer {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
unsafe extern "system" fn pointer_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut paint);
            let background = CreateSolidBrush(COLORREF(0));
            let rect = RECT {
                left: 0,
                top: 0,
                right: 90,
                bottom: 48,
            };
            FillRect(dc, &rect, background);
            let _ = DeleteObject(background.into());
            let brush = CreateSolidBrush(COLORREF(0x00e5c500));
            let old = SelectObject(dc, brush.into());
            let points = [
                POINT { x: 1, y: 1 },
                POINT { x: 4, y: 30 },
                POINT { x: 11, y: 23 },
                POINT { x: 19, y: 38 },
                POINT { x: 25, y: 35 },
                POINT { x: 17, y: 20 },
                POINT { x: 29, y: 18 },
            ];
            let _ = Polygon(dc, &points);
            SelectObject(dc, old);
            let _ = DeleteObject(brush.into());
            let badge = CreateSolidBrush(COLORREF(0x00352b20));
            let badge_rect = RECT {
                left: 32,
                top: 5,
                right: 64,
                bottom: 31,
            };
            FillRect(dc, &badge_rect, badge);
            let _ = DeleteObject(badge.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ffffff));
            let text: Vec<u16> = "AI".encode_utf16().collect();
            let _ = TextOutW(dc, 35, 9, &text);
            let _ = EndPaint(window, &paint);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}
