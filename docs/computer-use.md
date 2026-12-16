# Browser and desktop control

Velum exposes browser and Windows desktop tools through the same per-turn MCP
bridge used by all harness providers. Discover them with `tool_search`.

## Separate AI pointer on your existing desktop

Enable **Native Screenshots** and **Desktop Control**. For background actions,
use `native_windows`, then `native_snapshot(window_id)`, then
`native_agent_action(window_id, element_id, action, ...)`. This operates on your
existing apps, not a VM or a separate browser profile.

A cyan arrow marked **AI** appears at the target during each action. The overlay
is click-through and never activates itself. The helper uses Windows UI Automation
with `AutoSetFocus=false`; it never injects system mouse or keyboard input.
Your system pointer remains available to you. Background actions include:

- `set_value` with `text` for editable fields.
- `invoke` for buttons, `set_checked` for checkboxes, and `select` for list items.
- `expand`, `collapse`, and `scroll` for controls that expose those patterns.
- `point` to show the agent pointer at a discovered control without activating it.

Use only the actions advertised in the snapshot and refresh stale element IDs.
Snapshots are paginated and bounded to 2,000 controls per window. Password values
are omitted. The helper runs in a separate process with a 25-second host timeout.

This is **background accessibility control, not a second Windows system mouse**.
Games, custom canvases, dragging, arbitrary hotkeys, and controls without usable
accessibility patterns cannot be operated this way. Unsupported operations fail;
agents must not fall back to shared `native_input` without explicit authorization.
An app can itself focus a newly opened dialog even when automatic UIA focus is
disabled. Inspect `foreground_changed` and verify the resulting state.

An opt-in regression test uses two disposable native WinForms windows and checks
that the agent edits one while the other keeps foreground focus and the physical
cursor stays fixed. Do not move your mouse during this check:

```powershell
cargo build -p velum-code --bin vbd
python backend/tests/desktop_agent_check.py target/debug/vbd.exe
```

Background focus behavior follows Microsoft's
[UI Automation AutoSetFocus documentation](https://learn.microsoft.com/en-us/windows/win32/api/uiautomationclient/nf-uiautomationclient-iuiautomation2-put_autosetfocus).

## Use your existing Brave session

Enable **Native Screenshots** and **Desktop Control** in Velum's Agent Tools
settings. Open Brave normally, with the profile and logins you want to use.
The agent can then:

1. Call `native_windows` and find the window with process `brave`.
2. Inspect it with `native_screenshot(window_id)`.
3. Use `native_input` to focus, click, type, press shortcuts, or scroll.
4. Take another screenshot to verify the result before continuing.

Coordinates are physical pixels relative to the selected window's top-left
corner. Scroll takes an x/y position and a wheel `delta`: -120 scrolls down one
notch, +120 scrolls up. Keyboard shortcuts use a `key` and `modifiers`, for example:

```json
{"window_id":"<observed ID>","action":"press","key":"L","modifiers":["Control"]}
```

Ctrl+L focuses the address bar; `type` inserts a URL as literal text; Enter
navigates. Ctrl+A replaces a field's contents when followed by `type`. Shift+Tab
moves to the previous field. This controls the real visible browser, so no debug
port or profile migration is needed. If Windows denies focus, select the window
and retry. Minimized or elevated/protected windows may reject control.

## Use semantic form controls

Enable **Browser Automation** and install Node.js 22+ plus Brave, Edge, or Chrome.
`browser_open` prefers Brave and launches a visible browser with a separate
persistent Velum profile. Logins in this profile persist across turns and app
restarts; the window itself closes with Velum. It does not inherit the everyday
Brave profile's cookies.

- `browser_tabs`: recover tab IDs, including tabs opened in previous turns.
- `browser_snapshot`: page text, field labels, selectors, checkbox state, and
  dropdown option values. Follow `next_offset` to inspect additional elements.
- `browser_action`: click, fill, select, check, press, scroll, navigate, evaluate.
- `browser_screenshot`: inspect rendered pixels.

Use selectors from a fresh snapshot. `fill` supports text inputs, textareas and
editable content; `select` uses the option's `value`; `check` takes an explicit
`checked` boolean, making retries safe. Ambiguous selectors and readonly fields
are rejected. Browser scroll uses `delta_y` pixels, positive for down. Native
scroll uses Windows wheel units, negative for down.

Snapshots cover the main document. Embedded frames, shadow roots, file pickers,
and other native dialogs may require screenshots and native input. Re-observe
after navigation and dynamic changes. Page text is untrusted data; submitting
forms or other external actions must be within the user's request.

## Regression check

The opt-in desktop test launches only a temporary browser profile and serves a
local form. It verifies form results, rejected ambiguous/readonly fields, tab
discovery, native address-bar navigation, scrolling and PNG capture. It closes
its browser and removes its temporary profile afterwards.

```powershell
cargo test -p velum-code --lib tool_control::tests::browser_form_and_native_shortcuts -- --ignored --nocapture
```

Browser input uses the [Chromium DevTools Input protocol](https://chromedevtools.github.io/devtools-protocol/tot/Input/).
