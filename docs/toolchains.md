# Languages, LSP Toolchains & Gojo Roblox Sync

## 36 Bundled Tree-sitter Languages

VelumCode 2.0 compiles all 36 `gpui-component` Tree-sitter grammars directly into the binary — zero external installs required for AST-based syntax highlighting in both code buffers and agent chat markdown fences:

`Rust`, `Luau (Roblox)`, `Lua`, `TypeScript`, `TSX`, `JavaScript`, `JSDoc`, `Python`, `Go`, `C`, `C++`, `C#`, `Java`, `Kotlin`, `Swift`, `Zig`, `Ruby`, `PHP`, `Elixir`, `Scala`, `HTML / XML / SVG`, `CSS / SCSS`, `Astro`, `Svelte`, `JSON`, `TOML`, `YAML`, `SQL`, `GraphQL`, `Protobuf`, `Bash / Shell`, `CMake`, `Make`, `Markdown`, `Diff`, `EJS`, `ERB`.

Files are detected automatically by filename (`Cargo.toml`, `place.json`, `.luaurc`, `Makefile`, `CMakeLists.txt`, `tsconfig.json`), extension, or `#!` shebang, with manual override via the clickable status-bar language picker.

## Auto-Detecting LSP Toolchain Installer

Opening a workspace or source file triggers a non-blocking scan (`app/src/toolchains.rs`) that checks both existing system installs (`PATH`, `.cargo/bin`, `.rokit/bin`, `.aftman/bin`, `go/bin`, `.dotnet/tools`, `LLVM`) and Velum's managed tools folder:

```text
%LOCALAPPDATA%\Velum Code GPUI\tools\   (override with VELUM_TOOLS_DIR)
```

If a workspace or active file needs a missing language server, VelumCode displays a dismissible **Auto-Install** banner above the editor and lists all 8 toolchains under **Settings → Languages & LSP Toolchains**:

| Language | Markers Detected | Language Server | Auto-Install Strategy |
| --- | --- | --- | --- |
| **Roblox Luau** | `place.json`, `.luaurc`, `*.luau`, `rokit.toml`, `aftman.toml`, `wally.toml` | `luau-lsp` | Downloads Windows x64 `luau-lsp` release + official Roblox `globalTypes.d.luau` |
| **Rust** | `Cargo.toml`, `rust-toolchain.toml`, `*.rs` | `rust-analyzer` | Runs `rustup component add rust-analyzer` or downloads Windows release zip |
| **TypeScript / JS** | `package.json`, `tsconfig.json`, `*.ts`/`*.tsx`/`*.js` | `typescript-language-server` | Installs `typescript` + `typescript-language-server` into managed `tools/npm` |
| **Python** | `pyproject.toml`, `requirements.txt`, `*.py` | `basedpyright` / `pyright` / `pylsp` | Installs via `uv tool`, `pip --user`, or managed `npm` |
| **Go** | `go.mod`, `go.work`, `*.go` | `gopls` | Runs `go install golang.org/x/tools/gopls@latest` |
| **C / C++** | `CMakeLists.txt`, `compile_commands.json`, `*.c`/`*.cpp` | `clangd` | Downloads latest Windows `clangd` release zip |
| **Zig** | `build.zig`, `build.zig.zon`, `*.zig` | `zls` | Downloads latest Windows x86_64 `zls` release zip |
| **C#** | `*.csproj`, `*.sln`, `*.cs` | `csharp-ls` | Installs/updates via `dotnet tool install --global csharp-ls` |

Once installation finishes, VelumCode clears the cached server slot and re-announces all open tabs immediately so diagnostics, completions, hover, formatting, rename, and symbols activate without restarting.

## Native Gojo Roblox Studio Sync

When a workspace contains `place.json` (or `gojo.exe` is detected on `PATH` / `%LOCALAPPDATA%\Programs\Gojo\gojo.exe` in a Luau workspace), a **Gojo** control chip appears in the title bar alongside the Git branch chip:

- **Pull from Studio** (`gojo --pull <workspace>`) — pulls scripts from Roblox Studio into `place.json` / `src/` and reloads Explorer & unmodified open tabs automatically.
- **Push to Studio** (`gojo --push <workspace>`) — saves all dirty tabs first, then pushes `.server.luau`, `.client.luau`, and `.luau` scripts back to Studio.
- **Dry-Run Push** (`gojo --push <workspace> --dry-run`) — previews resolved Studio targets without modifying Studio.
- **Push & Create Missing** (`gojo --push <workspace> --create`) — pushes edits and creates missing Studio script instances.
