# Velum GPUI shell (prototype)

A native replacement for the WebView2 desktop UI, built on GPUI (Zed's UI
framework) with `gpui-component`, styled after Zed's One Dark. Threads talk to
the real Velum agent runner, tool approvals are answered in the transcript, the
sidebar lists saved conversations from earlier sessions, the composer's
provider and model pickers select who runs each conversation, and the sidebar
footer opens working Kanban, Bots, Memory and Settings panels.

```powershell
cargo run --release    # uses Rust 1.100.1 from rust-toolchain.toml
```

The shell lives in the notification area: closing the window hides it, and the
tray icon (left click or its menu) reopens it. "Quit Velum Code" in the tray
menu actually exits. The executable carries the Velum icon, so a shortcut to
it shows the icon in Explorer and on the taskbar.

## Logo and installer

The mark (`assets/velum.svg`, rendered to `velum.png` / multi-size
`velum.ico`) is a folded-ribbon "V" in the same language as the Gojo logo:
one spectrum gradient (cyan → blue → violet → magenta → orange → amber)
continuous across both arms, the right arm folding over the vertex.

`installer/build-installer.ps1` compiles `installer/Setup.cs` with the
.NET Framework `csc` into `dist/VelumCodeGPUI-Setup.exe` — a one-file,
per-user installer (no admin) with the shell embedded as a resource. It
installs to `%LOCALAPPDATA%\Programs\Velum Code GPUI`, adds Start Menu and
desktop shortcuts, registers an uninstaller (Settings → Apps), and drops a
`side-by-side.txt` marker next to the exe: the shell reads it at startup and
runs with its own identity and `%LOCALAPPDATA%\Velum Code GPUI\config` data,
side-by-side with the WebView app. Deleting the marker makes the shell share
the WebView app's identity and data again. Run `cargo build --release`
first, then the script.

## How it talks to the agent

The shell links `src-tauri` (`velum_code_lib`) and runs it **headless** on a
background thread (`velum_code_lib::headless`): the same runner, providers,
tools, memory and bots as the WebView app, but no windows, no tray and no
WebView. Turns start with `headless::send`; `agent-event` payloads stream back
and `src/backend.rs` decodes them into transcript rows.

- The backend launches this executable as its per-turn MCP tool adapter
  (`--velum-tool-stdio`), so `main` calls `headless::tool_adapter_main()` first.
- The shell shares the WebView app's identity and data. With the WebView app
  open, the single-instance plugin hands off to it and the shell exits. To run
  both side by side (development), isolate the shell:
  `$env:VELUM_ISOLATED_TEST=1; $env:VELUM_CODE_CONFIG_DIR="$env:TEMP\velum-gpui\config"`.
- `VELUM_WORKSPACE` sets the agent's working directory (default: home).
- "Ask before tools" is the default: `agent-interactions` snapshots render as
  approval cards above the composer, with the same choices the WebView app
  offers. "Auto-approve tools" skips approvals.
- Saved conversations come from the shared history directory; clicking one in
  the sidebar resumes it under its durable tab id.
- The provider menu lists all nine providers with their CLI presence
  (`headless::providers`). A conversation's provider is fixed, as in the
  WebView app, so choosing a different one starts a new conversation on it.
  New conversations default to Muse, the backend's default provider.
- The model menu lists the active conversation's provider CLI models
  (`provider_models::catalog`, cached per provider) and applies the choice
  with `agent_configure`.
- The Kanban panel drives the workspace board (`headless::kanban`): add a
  card, move it between columns, delete it; blockers from prerequisites are
  shown on the card. The Bots panel starts a conversation as a bot (its own
  provider and model) and opens its files. The Memory panel searches the
  vault, expands notes, and adds or deletes them.
- Settings persist under `settings.gpui` in the shared `appearance.json`
  (default provider, approval mode, sidebar) and are restored at startup.
- Every other control is live: the command palette (search icon) runs
  commands, threads and history; the bell and the status-bar problems count
  open the session's notifications; "Add context" attaches files as
  `@references`; the title-bar project chip opens the workspace folder and
  the branch chip shows the real git branch; the toolbar's More menu stops
  or closes the thread; the terminal button opens a terminal in the
  workspace.
- `Cargo.lock` was seeded from `src-tauri/Cargo.lock` so both builds compile
  the backend against the same Tauri stack (2.11.6).

## Layout

- `src/main.rs`: window, title bar, sidebar and history, approval cards,
  provider and model menus, composer, status bar, event handling
- `src/panels.rs`: Kanban, Bots, Memory and Settings panels, the command
  palette, notifications and the toolbar More menu
- `src/backend.rs`: headless backend bridge and event decoding
- `src/transcript.rs`: the transcript entity, embedded as a cached view so
  caret blinks and hovers don't re-render markdown rows
- `src/sample.rs`: transcript model for threads
- `src/tray.rs`: notification-area icon, tray menu, and window show/hide
- `src/palette.rs`, `assets/one-dark.json`: One Dark colors, theme, syntax palette
- `app.rc`, `assets/velum.ico`, `build.rs`: the icon embedded in the executable
  (source: `assets/velum.svg` / `assets/velum.png`)
- `installer/`: the one-file setup program (`Setup.cs`, `build-installer.ps1`)

## Patched GPUI Windows backend

`vendor/gpui-pre-windows` replaces the crates.io crate via `[patch.crates-io]`.
Upstream invalidates every window on every vblank, so an idle window wakes the
main thread at the display refresh rate (~6% of a core at 240 Hz). The patch
implements GPUI's existing frame-demand hooks (`frame_waker`,
`schedule_frame`) so the vsync thread sleeps until a window wants a frame.
Changes are marked `VELUM PATCH`; `patches/gpui-pre-windows-demand-vsync.patch`
is the diff against upstream 0.3.15, for reapplying on upgrade or upstreaming.

## Measured (240 Hz display)

| | WebView2 app | GPUI shell with backend |
|---|---|---|
| Private memory | ~430 MB (WebView processes) | ~80 MB total |
| Processes | 7+ | 1 |
| Idle CPU | ~0 after the CSS fix | 0.0-0.1% |
| Composer focused, caret blinking | | 0.4% |
