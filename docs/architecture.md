# Architecture Overview

VelumCode 2.0 combines two Rust crates in one native Windows executable (`velum-code-2.exe`):

1. **`app/` (`velum-code-2`)** — GPU-accelerated desktop shell built on `gpui` (`0.3.15`) and `gpui-component` (`0.12`).
2. **`src-tauri/` (`velum_code_lib`)** — Headless Velum agent runtime (`velum_code_lib::headless`) managing sessions, 9 CLI providers, tool approvals, MCP adapters, Kanban boards, bot profiles, and the memory vault.

## 4-Dock Resizable Workspace

```text
+---------------------------------------------------------------------------------+
| Title Bar: [Velum] / [Project v] [Explorer] [Branch v] [Gojo]   [P] [S] [|] [V] |
+-----------------+---------------------------------------+-----------------------+
| Left Dock       | Center Stage                          | Right Dock            |
| (Ctrl+B)        |  +----------------+----------------+  | (Ctrl+Shift+A)        |
|                 |  | EditorPane #1  | Split Editor   |  |                       |
| [Files|Search|  |  | (Tabs, Diff    | or Split       |  | Velum Agent Panel     |
|  Threads]       |  |  Pill, Blame,  | PreviewPane    |  | - Cached Transcript   |
|                 |  |  Tree-sitter,  | (Img/MD/Web)   |  | - Approval Cards      |
| Collapsible     |  |  LSP)          |                |  | - Provider / Model    |
| Symbol Outline  |  +----------------+----------------+  | - Composer (@context) |
|                 +---------------------------------------+                       |
| Kanban / Bots / | Bottom Dock (Ctrl+`): Multi-Tab ConPTY Terminal (+PS/+Bash)   |
| Memory / Setts  |                                                               |
+-----------------+---------------------------------------------------------------+
| Status Bar: [Problems] [Terminal]   [Ln:Col] [Wrap] [LF] [Language] [Agent]     |
+---------------------------------------------------------------------------------+
```

## Module Map (`app/src/`)

| Module | Responsibility |
| --- | --- |
| `main.rs` | Workspace root entity, 4-dock resizable layout, shortcuts, capture-phase modal key handling, session restore, and headless backend bridge |
| `editor.rs` | Multi-tab `EditorPane`, split groups, dirty-tab close guard, git diff pill & blame bar, LSP wiring, `Ctrl+K` / `Ctrl+L` helpers, `Ctrl+G` parser |
| `languages.rs` | 36-language Tree-sitter catalog, filename/extension/shebang detection, and `LanguageRegistry` aliases |
| `lsp.rs` | Async stdio JSON-RPC 2.0 client (diagnostics, hover, completions, definition, code actions, formatting, rename, document & workspace symbols) |
| `toolchains.rs` | Workspace language detection, managed `%LOCALAPPDATA%\Velum Code GPUI\tools\` installer, and Gojo Studio sync runner |
| `explorer.rs` | Lazy workspace file tree, inline New File/Folder, Rename (`F2`), Recycle-Bin Delete, collapsible Symbol Outline, and `Ctrl+P` fuzzy index |
| `search.rs` | Off-thread literal/regex workspace search & replace (`Ctrl+Shift+F` / `Ctrl+Shift+H`) |
| `diff_view.rs` | Source Control panel (`git status`, Stage/Unstage/Discard/Commit, Fetch/Pull/Push, Commit History `git show`, branch listing/checkout/create, file numstat & blame) |
| `preview.rs` | Native Image/SVG viewer, live Markdown preview, and child `wry` WebView2 host synced to GPUI bounds with overlay obscuring |
| `terminal.rs` | Multi-tab `TerminalDock` over ConPTY + `alacritty_terminal` (`PowerShell`, `Git Bash`, `CMD`) with `Ctrl+click` editor jumps |
| `watcher.rs` | Debounced `notify` 9 OS filesystem watcher filtering caches while watching source files, `.git/HEAD`, and `.git/index` |
| `panels.rs` | Kanban, Bots, Memory, Settings (Themes + Toolchains), Command Palette, Quick Open, Go-to-Line, Go-to-Symbol, Inline AI Edit, Recent Workspaces, Branch & Gojo popovers |
| `palette.rs` | Dynamic atomic palette backing `One Dark`, `One Light`, `Tokyo Night`, and `Catppuccin Mocha` |
| `transcript.rs` | Cached virtualized agent transcript with clickable `Open` / `Diff` chips on tool cards |
| `backend.rs`, `tray.rs` | Headless Tauri backend IPC bridge, system tray show/hide/quit, and single-instance sidecar mode |

## Demand-Driven Vsync Patch (0.0% Idle CPU)

`app/vendor/gpui-pre-windows` overrides upstream `gpui-pre-windows` (`0.3.15`) via `[patch.crates-io]`. Upstream invalidates windows on every display vblank (~6% CPU at 240 Hz); the Velum patch (`app/patches/gpui-pre-windows-demand-vsync.patch`) hooks GPUI's `frame_waker` / `schedule_frame` signals so the vsync thread sleeps until a frame is actually requested. All background work (Git, LSP, file indexing, search, watcher, toolchains, Gojo) runs off the UI thread with `CREATE_NO_WINDOW` (`0x0800_0000`).
