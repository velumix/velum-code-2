<div align="center">

<img src="app/assets/velum.svg" alt="VelumCode 2.0 Logo" width="96" height="96" />

# VelumCode 2.0

**Native Zed-style desktop IDE & AI agent workspace built on [GPUI](https://github.com/zed-industries/zed).**

[![Rust 1.100.1](https://img.shields.io/badge/Rust-1.100.1-d07277?logo=rust&logoColor=white)](app/rust-toolchain.toml)
[![GPUI Shell](https://img.shields.io/badge/UI-GPUI%20%2B%20gpui--component-74ade8)](app/Cargo.toml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-a1c181)](LICENSE)
[![Platform: Windows](https://img.shields.io/badge/Platform-Windows%20x64-b477cf)](#build--install)
[![Docs: GitHub Pages](https://img.shields.io/badge/Docs-GitHub%20Pages-00c2ff)](https://velumix.github.io/velum-code-2/)
[![Releases](https://img.shields.io/github/v/release/velumix/velum-code-2?label=Release&color=a1c181)](https://github.com/velumix/velum-code-2/releases/latest)

[Documentation Site](https://velumix.github.io/velum-code-2/) · [Latest Release](https://github.com/velumix/velum-code-2/releases/latest) · [Keyboard Shortcuts](docs/shortcuts.md) · [Languages & Toolchains](docs/toolchains.md) · [Architecture](docs/architecture.md) · [GPUI Shell Notes](app/README.md)

</div>

---

VelumCode 2.0 pairs a native, GPU-accelerated **4-dock Zed-style IDE** with the Velum multi-provider agent backend (`velum_code_lib`) — **one Rust process, no Electron, no WebView shell, no Tauri** (removed in v2.24.0; the only WebView2 surface left is the opt-in web preview pane). VelumCode renders its code editor, explorer, terminal, diff viewer, and agent transcript directly on GPUI with a demand-driven Windows vsync patch — keeping idle memory near **~80 MB** and idle CPU at **0.0–0.1%**.

## Highlights

| Area | Capabilities |
| --- | --- |
| **Multi-Tab Code Editor** | 36 bundled Tree-sitter grammars + Luau (Roblox), split editor panes (`Ctrl+\`), **real Git gutter bars** + inline hunk nav (`Alt+F5`) & single-hunk `Revert Hunk`, `Ctrl+/` comments, `Alt+Up/Down` move lines, `Ctrl+D` multi-cursor next occurrence, `Ctrl+Shift+K` delete line, `Shift+Alt+Down` duplicate line, right-click Tab context menus & reorder, breadcrumbs, code folding, auto-close, smart indent, `Ctrl+F`, soft wrap (`Alt+Z`), font zoom (`Ctrl+=`/`-`/`0`), `LF`/`CRLF` preservation, unsaved-changes close guard, and on-demand line `Blame`. |
| **LSP & Auto-Toolchains** | Built-in async stdio LSP client (diagnostics, hover, completions, go-to-definition, **`Ctrl+.` Quick Fix & Code Actions**, `Shift+Alt+F` format / Format-on-Save, `F2` cross-file rename, `Ctrl+Shift+O` / `Ctrl+T` symbols) + one-click toolchain installer for **Roblox Luau (`luau-lsp` + `globalTypes.d.luau`)**, **Rust**, **TS/JS**, **Python**, **Go**, **C/C++**, **Zig**, and **C#**. |
| **Native Gojo Roblox Sync** | Pure-Rust in-app bridge to Roblox Studio (auto-installed Luau plugin, zero external processes). Detects Gojo projects (`place.json`, `.server.luau`, `.client.luau`, `.luau`), surfacing a title-bar **Gojo** control to `Pull`, `Push`, `Dry-Run Push`, `Push & Create`, plus playtest start/stop directly against Roblox Studio. |
| **Split Preview (`Ctrl+Shift+V`)** | Side-by-side native viewer for **Images & SVGs** (zoom + dark/light backdrop), **live Markdown** synced as you type, and an embedded **WebView2** localhost/web preview with Back/Forward/Reload, Full/Tablet/Mobile viewports, and DevTools. |
| **Explorer, Search & Navigation** | Lazy project tree (`Ctrl+B`) with New File/Folder, inline Rename (`F2`), Recycle-Bin Delete, `@file` attach, collapsible live **Symbol Outline**, Quick Open (`Ctrl+P`), Go-to-Line (`Ctrl+G`), Workspace Search & Replace (`Ctrl+Shift+F` / `Ctrl+Shift+H`), Recent Workspaces (`Ctrl+Alt+O`), keyboard `Up`/`Down`/`Esc` modal navigation, and a live `notify` OS file watcher. |
| **Git Source Control (`Ctrl+Shift+G`)** | Syntax-highlighted Split/Unified Diff viewer, `git status` Staged/Unstaged lists, Stage/Stage All/Unstage/Discard/Commit, Fetch/Pull/Push, clickable **Commit History** browser, and a title-bar **Branch Switcher** popover. |
| **Multi-Tab Terminal (`Ctrl+\``)** | Persistent ConPTY + `alacritty_terminal` tabs (`Ctrl+Shift+\``) supporting **PowerShell (`+PS`)**, **Git Bash (`+Bash`)**, and **CMD (`+CMD`)**, with `Ctrl+click` jumping straight from compiler errors to `path:line:col` in the editor. |
| **Docked Velum Agent (`Ctrl+Shift+A`)** | Code and AI side-by-side: `Ctrl+L` attaches highlighted lines (`file:L12-L34`), `Ctrl+K` opens a floating **Inline AI Edit** prompt with a post-turn **View Diff** banner, **automatic Pre-Turn File Checkpoints** with one-click **Restore Checkpoint** rollback, clickable `Open`/`Diff` chips on tool cards, plus full **Kanban**, **Bots**, **Memory Vault**, and **Settings** views. |
| **Bots, Automations & Team Room** | **Bots Studio** profiles (own identity, provider/model, skills, private memory vault, optional cron schedule on any of 9 providers), **Automations** running scheduled Kanban jobs with teammate **handoffs & delegation** (4-step chain cap), and the **Team Room** — a live War Room + bot group chat where runs, board moves, and handoffs stream in automatically, bots post progress and ask each other questions, and you **@mention any bot** to put it to work. |
| **4 Built-In Themes** | Instant live switching across **One Dark**, **One Light**, **Tokyo Night**, and **Catppuccin Mocha** (full 41-token Tree-sitter syntax maps), persisted in `settings.gpui`. |
| **Auto-Updates & CI Releases** | Built-in GitHub Releases auto-updater (`app/src/updater.rs`) checks `latest.json` on startup, verifies SHA-256 digests, and silently upgrades + relaunches via `VelumCodeGPUI-Setup.exe /quiet /relaunch`. Every push to `main` automatically bumps semver and publishes a new Windows x64 release via `.github/workflows/release.yml`. |

## Measured Footprint (240 Hz Windows Display)

| Metric | Previous WebView2 release | VelumCode 2.0 (GPUI + backend, 1 process) |
| --- | --- | --- |
| Private memory | ~430 MB | **~80 MB** |
| Processes | 7+ | **1** |
| Idle CPU | ~0% | **0.0–0.1%** |
| Composer focused (caret blink) | — | **0.4%** |

## Build & Install

### Prerequisites
- **Windows 10 / 11 (x64)**
- **Rust `1.100.1`** (automatically selected by [`app/rust-toolchain.toml`](app/rust-toolchain.toml))
- **.NET Framework 4.x `csc.exe`** (ships with Windows — used only by `build-installer.ps1`)

### Build from Source

```powershell
cd app
cargo test --workspace               # app + backend test suites
cargo build --release                # -> app\target\release\velum-code-2.exe
.\installer\build-installer.ps1      # -> app\dist\VelumCodeGPUI-Setup.exe
```

### Run Side-by-Side (Isolated Config)

The Windows installer drops a `side-by-side.txt` marker next to `velum-code-2.exe` so it runs with its own identity and data under `%LOCALAPPDATA%\Velum Code GPUI\config`, cleanly alongside any legacy WebView install. For local `cargo run` development:

```powershell
$env:VELUM_ISOLATED_TEST = "1"
$env:VELUM_CODE_CONFIG_DIR = "$env:TEMP\velum-gpui\config"
$env:VELUM_WORKSPACE = (Get-Location).Path
cargo run --release
```

## Essential Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+P` | Quick Open file (fuzzy) |
| `Ctrl+G` | Go to `line` or `line:col` |
| `Ctrl+Shift+O` / `Ctrl+T` | Go to Symbol in File / Workspace |
| `Ctrl+Shift+P` | Command Palette |
| `Ctrl+K` / `Ctrl+L` | Inline AI Edit / Send Selection (`file:L1-L2`) to Agent |
| `Ctrl+\` / `Ctrl+Shift+V` | Toggle Split Editor / Split Preview (Image, Markdown, WebView2) |
| `Ctrl+Shift+F` / `Ctrl+Shift+H` | Workspace Search / Search & Replace |
| `Ctrl+Shift+G` | Git Source Control, Diff & Commit History |
| `Ctrl+\`` / `Ctrl+Shift+\`` | Toggle Terminal Dock / New Terminal Tab |
| `Ctrl+B` / `Ctrl+Shift+A` | Toggle Left Sidebar / Right Agent Dock |
| `Ctrl+Alt+O` | Recent Workspaces Switcher |
| `F2` / `Shift+Alt+F` | Rename Symbol / Format Document via LSP |

See the full reference in [docs/shortcuts.md](docs/shortcuts.md).

## Repository Layout

| Path | Description |
| --- | --- |
| [`app/`](app/) | Native GPUI IDE shell (`velum-code-2`), 36-language editor, LSP, toolchains, preview, terminal, tray, and single-file Windows installer |
| [`backend/`](backend/) | Velum agent backend crate (`velum_code_lib`, Tauri-free since v2.24.0): runner, 9 CLI providers, tools, Kanban, bots, automations, Team Room, memory vault, and remote companion API |
| [`docs/`](docs/) | Static GitHub Pages documentation site (`index.html`, `styles.css`, `app.js`) and Markdown guides |
| [`.github/workflows/pages.yml`](.github/workflows/pages.yml) | Automated GitHub Actions workflow deploying `docs/` to GitHub Pages |
| [`legal/`](legal/), `*.md` | Apache-2.0 license, third-party notices, and legal metadata |

## License

Licensed under the [Apache License 2.0](LICENSE). Split from [velumix/VelumCode](https://github.com/velumix/VelumCode) (`gpui-shell`).
