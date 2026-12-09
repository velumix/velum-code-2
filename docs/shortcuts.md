# Keyboard Shortcuts Reference

Every floating modal (`Ctrl+P`, `Ctrl+Shift+P`, `Ctrl+Shift+O`, `Ctrl+T`) supports `Up` / `Down` selection, `Enter` to confirm, and `Esc` to dismiss any open modal, popover, or menu.

## Navigation & Overlays

| Shortcut | Action |
| --- | --- |
| `Ctrl+P` | Fuzzy Quick Open file |
| `Ctrl+G` | Go to `line` or `line:col` in active editor |
| `Ctrl+Shift+O` | Go to Symbol in active file (LSP `documentSymbol`) |
| `Ctrl+T` | Go to Symbol across workspace (LSP `workspace/symbol`) |
| `Ctrl+Shift+P` | Command Palette (commands, themes, threads, history) |
| `Ctrl+Alt+O` | Recent Workspaces Switcher popover |
| `Ctrl+Shift+X` | Open Extensions & Plugins marketplace |
| `Ctrl+,` | Open Settings & Keyboard Shortcuts reference |
| `Esc` | Close active modal, popover, or menu |

## Code Editor & Panes

| Shortcut | Action |
| --- | --- |
| `Ctrl+S` | Save active file (runs LSP Format-on-Save when enabled) |
| `Ctrl+Shift+S` | Save all dirty buffers |
| `Ctrl+W` | Close active tab (with Save/Discard/Cancel guard when dirty) |
| `Ctrl+Shift+T` | Reopen most recently closed editor tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / Previous editor tab |
| `Ctrl+\` | Toggle side-by-side Split Editor pane |
| `Ctrl+Shift+V` | Toggle Antigravity-style Split Preview (Images/SVG, Markdown, WebView2) |
| `Ctrl+F` | Find / Replace inside active buffer |
| `Alt+Z` | Toggle Soft Wrap across editor panes |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom editor font in / out / reset to 13px |
| `Ctrl+/` | Toggle language-aware line comment on line or selection |
| `Alt+Up` / `Alt+Down` | Move current line or selected block up / down |
| `Shift+Alt+Down` | Duplicate current line or selected block below |
| `Ctrl+Shift+K` | Delete current line or selected lines |
| `Ctrl+D` | Select word under cursor / add next occurrence (multi-cursor) |
| Right-Click Tab / Row | Context menus for Tab reorder/close & Explorer file actions |

## LSP Intelligence

| Shortcut | Action |
| --- | --- |
| `Shift+Alt+F` | Format document via active language server |
| `Ctrl+.` | Open floating LSP Quick Fix & Code Actions modal |
| `Shift+F12` | Find All References across workspace via LSP |
| `Ctrl+Shift+Space` | Trigger LSP call Signature Help tooltip |
| `Ctrl+Shift+M` | Open Problems panel (severity filters + one-click Fix with Agent) |
| `F2` | Rename symbol across open & workspace files (or rename item in Explorer) |
| Hover / `Ctrl+Click` | LSP hover documentation & go-to-definition |

## Workspace, Git, Terminal & Agent

| Shortcut | Action |
| --- | --- |
| `Ctrl+B` | Toggle Left Sidebar (Files + Outline / Search / Threads) |
| `Ctrl+Shift+F` | Workspace-wide Search (literal / regex / case-sensitive) |
| `Ctrl+Shift+H` | Workspace-wide Search & Replace |
| `Ctrl+Shift+G` | Open Git Source Control, Split/Unified Diff & Commit History |
| `Alt+F5` / `Shift+Alt+F5` | Jump to Next / Previous Git gutter hunk (with inline Revert Hunk) |
| `Ctrl+\`` | Toggle bottom multi-tab Terminal dock |
| `Ctrl+Shift+\`` | Open new Terminal tab (`+PS`, `+Bash`, `+CMD`) |
| `Ctrl+Shift+A` | Toggle Right Velum Agent dock |
| `Ctrl+L` | Attach highlighted line range (`file:Lstart-Lend`) or file to Agent |
| `Ctrl+K` | Open floating Inline AI Edit prompt with post-turn Quick Diff jump |

## Notebooks (`.ipynb`)

| Shortcut | Action |
| --- | --- |
| `Shift+Enter` | Run active cell and advance to the next cell |
| `Ctrl+Enter` | Run active cell in place |
