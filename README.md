# VelumCode 2.0

Native desktop Velum Code built on [GPUI](https://github.com/zed-industries/zed) (Zed-style), with the Velum agent backend running headless inside the shell.

## Layout

| Path | What |
| --- | --- |
| `app/` | GPUI desktop shell (window, panels, terminal, tray, installer) |
| `src-tauri/` | Agent backend crate (`velum_code_lib`): runner, providers, tools, memory, bots — used via `velum_code_lib::headless` |
| `src/assets/`, `examples/` | Catalog and example data the backend embeds at compile time |
| `dist/` | Stub page; the backend's `tauri::generate_context!` requires a frontend dir |
| `legal/`, `*.md` | License and notice files |

## Build

```powershell
cd app
cargo build --release
.\installer\build-installer.ps1   # -> app\dist\VelumCodeGPUI-Setup.exe
```

Split from [velumix/VelumCode](https://github.com/velumix/VelumCode) (branch `gpui-shell`).
