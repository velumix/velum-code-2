//! Automatic language/project detection and one-click LSP & toolchain
//! installation (Roblox Luau, Rust, TypeScript/JS, Python, Go, C/C++, Zig, C#).
//!
//! Binaries managed by Velum Code live under:
//! `%LOCALAPPDATA%\Velum Code GPUI\tools\` (overrideable via `VELUM_TOOLS_DIR`),
//! keeping user global PATH clean while also detecting any servers already
//! installed via `PATH`, `rustup`/`.cargo`, `rokit`, `aftman`, `go`, `dotnet`,
//! or `LLVM`.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolchainSpec {
    /// Stable identifier matching `lsp.rs` server keys.
    pub key: &'static str,
    /// Human-readable display name.
    pub name: &'static str,
    /// Primary LSP binary/package label.
    pub server_name: &'static str,
    /// Short summary of what installing will fetch/run.
    pub install_hint: &'static str,
    /// Canonical language IDs from `languages.rs` served by this toolchain.
    pub languages: &'static [&'static str],
}

pub const ALL_TOOLCHAINS: &[ToolchainSpec] = &[
    ToolchainSpec {
        key: "luau",
        name: "Roblox Luau",
        server_name: "luau-lsp",
        install_hint: "Downloads luau-lsp (Windows x64) + Roblox globalTypes.d.luau",
        languages: &["luau"],
    },
    ToolchainSpec {
        key: "rust",
        name: "Rust",
        server_name: "rust-analyzer",
        install_hint: "Installs rust-analyzer via rustup or GitHub Release",
        languages: &["rust"],
    },
    ToolchainSpec {
        key: "ts",
        name: "TypeScript / JavaScript",
        server_name: "typescript-language-server",
        install_hint: "Installs typescript + typescript-language-server via npm",
        languages: &["typescript", "tsx", "javascript"],
    },
    ToolchainSpec {
        key: "python",
        name: "Python",
        server_name: "basedpyright",
        install_hint: "Installs basedpyright via uv/pip (or pyright via npm)",
        languages: &["python"],
    },
    ToolchainSpec {
        key: "go",
        name: "Go",
        server_name: "gopls",
        install_hint: "Installs gopls via `go install`",
        languages: &["go"],
    },
    ToolchainSpec {
        key: "c_cpp",
        name: "C / C++",
        server_name: "clangd",
        install_hint: "Downloads clangd (Windows) from GitHub Releases",
        languages: &["c", "cpp"],
    },
    ToolchainSpec {
        key: "zig",
        name: "Zig",
        server_name: "zls",
        install_hint: "Downloads zls (Windows x86_64) from GitHub Releases",
        languages: &["zig"],
    },
    ToolchainSpec {
        key: "csharp",
        name: "C#",
        server_name: "csharp-ls",
        install_hint: "Installs csharp-ls via `dotnet tool install`",
        languages: &["csharp"],
    },
    ToolchainSpec {
        key: "wgsl",
        name: "WebGPU WGSL",
        server_name: "wgsl-analyzer",
        install_hint: "Downloads wgsl-analyzer (Windows x64) or installs via `cargo install`",
        languages: &["wgsl"],
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub source: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolchainStatus {
    pub spec: ToolchainSpec,
    pub detected_in_workspace: bool,
    pub installed_path: Option<PathBuf>,
    pub installed_source: Option<&'static str>,
    pub detail: String,
}

impl ToolchainStatus {
    pub fn is_installed(&self) -> bool {
        self.installed_path.is_some()
    }
}

pub fn spec_by_key(key: &str) -> Option<ToolchainSpec> {
    ALL_TOOLCHAINS.iter().copied().find(|s| s.key == key)
}

pub fn spec_for_language(language_id: &str) -> Option<ToolchainSpec> {
    ALL_TOOLCHAINS
        .iter()
        .copied()
        .find(|s| s.languages.contains(&language_id))
}

/// Root folder for Velum-managed LSP binaries and language definitions.
pub fn tools_root() -> PathBuf {
    if let Ok(custom) = std::env::var("VELUM_TOOLS_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("Velum Code GPUI").join("tools");
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        return PathBuf::from(home).join(".velum-tools");
    }
    PathBuf::from(".velum-tools")
}

pub fn managed_bin_dir() -> PathBuf {
    tools_root().join("bin")
}

pub fn managed_npm_dir() -> PathBuf {
    tools_root().join("npm")
}

pub fn luau_definitions_path() -> PathBuf {
    tools_root().join("luau").join("globalTypes.d.luau")
}

/// Scans `workspace` for project markers / source extensions and checks
/// whether each toolchain's language server is currently installed.
pub fn scan_workspace(workspace: &Path) -> Vec<ToolchainStatus> {
    let detected = detect_workspace_keys(workspace);
    ALL_TOOLCHAINS
        .iter()
        .copied()
        .map(|spec| {
            let resolved = resolve_command_for_key(spec.key, workspace);
            let detail = match (&resolved, spec.key) {
                (Some(cmd), "luau") => {
                    let defs = luau_definitions_path().is_file();
                    let gojo_proj = workspace.join("place.json").is_file();
                    let gojo_cli = find_gojo_binary().is_some();
                    match (defs, gojo_proj || gojo_cli) {
                        (true, true) => format!("{} · Roblox types + Gojo", cmd.source),
                        (true, false) => format!("{} · Roblox types ready", cmd.source),
                        (false, true) => format!("{} · Gojo ready", cmd.source),
                        (false, false) => cmd.source.to_owned(),
                    }
                }
                (Some(cmd), _) => cmd.source.to_owned(),
                (None, _) => spec.install_hint.to_owned(),
            };
            ToolchainStatus {
                spec,
                detected_in_workspace: detected.contains(spec.key),
                installed_path: resolved.as_ref().map(|r| r.program.clone()),
                installed_source: resolved.as_ref().map(|r| r.source),
                detail,
            }
        })
        .collect()
}

/// Detects which toolchain keys are relevant to `workspace` by inspecting the
/// root directory and 1–2 levels of common source subdirectories.
pub fn detect_workspace_keys(workspace: &Path) -> HashSet<&'static str> {
    let mut keys = HashSet::new();
    let mut dirs_to_scan = vec![workspace.to_path_buf()];
    for sub in ["src", "app", "packages", "client", "server", "shared"] {
        let candidate = workspace.join(sub);
        if candidate.is_dir() {
            dirs_to_scan.push(candidate);
        }
    }

    for dir in dirs_to_scan {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten().take(200) {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            // Project manifest markers
            if matches!(
                lower.as_str(),
                "place.json"
                    | ".luaurc"
                    | "rokit.toml"
                    | "aftman.toml"
                    | "wally.toml"
                    | "selene.toml"
            ) || lower.ends_with(".project.json")
            {
                keys.insert("luau");
            }
            if matches!(lower.as_str(), "cargo.toml" | "rust-toolchain.toml") {
                keys.insert("rust");
            }
            if matches!(
                lower.as_str(),
                "package.json" | "tsconfig.json" | "jsconfig.json" | "deno.json" | "bun.lockb"
            ) {
                keys.insert("ts");
            }
            if matches!(
                lower.as_str(),
                "pyproject.toml"
                    | "requirements.txt"
                    | "setup.py"
                    | "pipfile"
                    | "pyrightconfig.json"
            ) {
                keys.insert("python");
            }
            if matches!(lower.as_str(), "go.mod" | "go.work") {
                keys.insert("go");
            }
            if matches!(
                lower.as_str(),
                "cmakelists.txt" | "compile_commands.json" | "meson.build"
            ) {
                keys.insert("c_cpp");
            }
            if matches!(lower.as_str(), "build.zig" | "build.zig.zon") {
                keys.insert("zig");
            }
            if lower.ends_with(".csproj") || lower.ends_with(".sln") {
                keys.insert("csharp");
            }

            // Source file extension hints
            if path.is_file() {
                if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                    match ext.to_ascii_lowercase().as_str() {
                        "luau" => {
                            keys.insert("luau");
                        }
                        "rs" => {
                            keys.insert("rust");
                        }
                        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" => {
                            keys.insert("ts");
                        }
                        "py" | "pyi" => {
                            keys.insert("python");
                        }
                        "go" => {
                            keys.insert("go");
                        }
                        "c" | "cpp" | "cc" | "cxx" | "hpp" => {
                            keys.insert("c_cpp");
                        }
                        "zig" => {
                            keys.insert("zig");
                        }
                        "cs" => {
                            keys.insert("csharp");
                        }
                        "wgsl" | "wesl" => {
                            keys.insert("wgsl");
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    keys
}

/// Resolves the executable + arguments for a canonical language ID in `workspace`.
pub fn resolve_lsp_command(language_id: &str, workspace: &Path) -> Option<ResolvedCommand> {
    let spec = spec_for_language(language_id)?;
    resolve_command_for_key(spec.key, workspace)
}

/// Resolves the executable + launch args for a toolchain key (`luau`, `rust`, ...).
pub fn resolve_command_for_key(key: &str, workspace: &Path) -> Option<ResolvedCommand> {
    match key {
        "luau" => {
            let (program, source) = find_binary(
                &["luau-lsp.exe", "luau-lsp"],
                &[
                    managed_bin_dir(),
                    home_join(".rokit/bin"),
                    home_join(".aftman/bin"),
                    home_join(".cargo/bin"),
                ],
            )?;
            let args = build_luau_lsp_args(workspace, &luau_definitions_path());
            Some(ResolvedCommand {
                program,
                args,
                source,
            })
        }
        "rust" => {
            let (program, source) = find_binary(
                &["rust-analyzer.exe", "rust-analyzer"],
                &[managed_bin_dir(), home_join(".cargo/bin")],
            )?;
            Some(ResolvedCommand {
                program,
                args: Vec::new(),
                source,
            })
        }
        "ts" => {
            let npm_bin = managed_npm_dir().join("node_modules").join(".bin");
            let (program, source) = find_binary(
                &[
                    "typescript-language-server.cmd",
                    "typescript-language-server.exe",
                    "typescript-language-server",
                ],
                &[npm_bin, managed_bin_dir()],
            )?;
            Some(ResolvedCommand {
                program,
                args: vec!["--stdio".into()],
                source,
            })
        }
        "python" => {
            let npm_bin = managed_npm_dir().join("node_modules").join(".bin");
            let mut extra = vec![
                managed_bin_dir(),
                npm_bin,
                home_join(".local/bin"),
                home_join(".cargo/bin"),
            ];
            if let Some(roaming) = std::env::var_os("APPDATA") {
                let py_root = PathBuf::from(roaming).join("Python");
                if let Ok(entries) = std::fs::read_dir(py_root) {
                    for entry in entries.flatten() {
                        let scripts = entry.path().join("Scripts");
                        if scripts.is_dir() {
                            extra.push(scripts);
                        }
                    }
                }
            }
            if let Some((program, source)) = find_binary(
                &[
                    "basedpyright-langserver.exe",
                    "basedpyright-langserver.cmd",
                    "basedpyright-langserver",
                    "pyright-langserver.cmd",
                    "pyright-langserver.exe",
                    "pyright-langserver",
                ],
                &extra,
            ) {
                return Some(ResolvedCommand {
                    program,
                    args: vec!["--stdio".into()],
                    source,
                });
            }
            let (program, source) = find_binary(&["pylsp.exe", "pylsp"], &extra)?;
            Some(ResolvedCommand {
                program,
                args: Vec::new(),
                source,
            })
        }
        "go" => {
            let (program, source) = find_binary(
                &["gopls.exe", "gopls"],
                &[managed_bin_dir(), home_join("go/bin")],
            )?;
            Some(ResolvedCommand {
                program,
                args: Vec::new(),
                source,
            })
        }
        "c_cpp" => {
            let (program, source) = find_binary(
                &["clangd.exe", "clangd"],
                &[
                    managed_bin_dir(),
                    tools_root().join("clangd").join("bin"),
                    PathBuf::from(r"C:\Program Files\LLVM\bin"),
                ],
            )?;
            Some(ResolvedCommand {
                program,
                args: Vec::new(),
                source,
            })
        }
        "zig" => {
            let (program, source) = find_binary(
                &["zls.exe", "zls"],
                &[managed_bin_dir(), home_join(".local/bin")],
            )?;
            Some(ResolvedCommand {
                program,
                args: Vec::new(),
                source,
            })
        }
        "csharp" => {
            let (program, source) = find_binary(
                &["csharp-ls.exe", "csharp-ls"],
                &[managed_bin_dir(), home_join(".dotnet/tools")],
            )?;
            Some(ResolvedCommand {
                program,
                args: Vec::new(),
                source,
            })
        }
        "wgsl" => {
            let (program, source) = find_binary(
                &["wgsl-analyzer.exe", "wgsl-analyzer"],
                &[managed_bin_dir(), home_join(".cargo/bin")],
            )?;
            Some(ResolvedCommand {
                program,
                args: Vec::new(),
                source,
            })
        }
        _ => None,
    }
}

/// Locates Gojo (`gojo.exe`) on PATH or in `%LOCALAPPDATA%\Programs\Gojo`.
pub fn find_gojo_binary() -> Option<PathBuf> {
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        let installed = PathBuf::from(base)
            .join("Programs")
            .join("Gojo")
            .join("gojo.exe");
        if installed.is_file() {
            return Some(installed);
        }
    }
    find_on_path(&["gojo.exe", "gojo"])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GojoAction {
    Pull,
    Push,
    PushDryRun,
    PushCreate,
}

impl GojoAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pull => "Pull from Studio",
            Self::Push => "Push to Studio",
            Self::PushDryRun => "Dry-Run Push",
            Self::PushCreate => "Push & Create Missing",
        }
    }

    #[allow(dead_code)]
    pub fn cli_args(self, workspace: &Path) -> Vec<String> {
        let dir = workspace.display().to_string();
        match self {
            Self::Pull => vec!["--pull".into(), dir],
            Self::Push => vec!["--push".into(), dir],
            Self::PushDryRun => vec!["--push".into(), dir, "--dry-run".into()],
            Self::PushCreate => vec!["--push".into(), dir, "--create".into()],
        }
    }
}

/// Executes a Gojo Roblox Studio sync command (`--pull` or `--push`) cleanly off
/// the UI thread with no console window flash.
#[allow(dead_code)]
pub fn run_gojo(workspace: &Path, action: GojoAction) -> Result<String, String> {
    let exe = find_gojo_binary().ok_or_else(|| {
        "Gojo (`gojo.exe`) not found on PATH or in %LOCALAPPDATA%\\Programs\\Gojo.".to_owned()
    })?;
    let args = action.cli_args(workspace);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run_cmd_path(&exe, &arg_refs)?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        Ok(format!("Gojo {} finished.", action.label()))
    } else {
        // Keep the last meaningful lines concise for the popover notice.
        let lines: Vec<&str> = trimmed.lines().collect();
        Ok(lines[lines.len().saturating_sub(3)..].join(" · "))
    }
}

/// Constructs `luau-lsp` launch arguments with Roblox API definitions and an
/// optional workspace `sourcemap.json` when present.
pub fn build_luau_lsp_args(workspace: &Path, definitions_path: &Path) -> Vec<String> {
    let mut args = vec!["lsp".to_owned()];
    if definitions_path.is_file() {
        args.push(format!("--definitions={}", definitions_path.display()));
    }
    let sourcemap = workspace.join("sourcemap.json");
    if sourcemap.is_file() {
        args.push(format!("--sourcemap={}", sourcemap.display()));
    }
    args
}

/// Installs the language server (and Roblox type definitions for Luau) into the
/// managed Velum tools folder or via the language's official toolchain manager.
/// Runs synchronously — call from a worker thread!
pub fn install_toolchain(key: &str) -> Result<String, String> {
    let _ = std::fs::create_dir_all(managed_bin_dir());
    match key {
        "luau" => install_luau_lsp(),
        "rust" => install_rust_analyzer(),
        "ts" => install_ts_lsp(),
        "python" => install_python_lsp(),
        "go" => install_gopls(),
        "c_cpp" => install_clangd(),
        "zig" => install_zls(),
        "csharp" => install_csharp_ls(),
        "wgsl" => install_wgsl_analyzer(),
        _ => Err(format!("Unknown toolchain '{key}'.")),
    }
}

fn install_luau_lsp() -> Result<String, String> {
    let bin_dir = managed_bin_dir();
    let luau_dir = tools_root().join("luau");
    let _ = std::fs::create_dir_all(&bin_dir);
    let _ = std::fs::create_dir_all(&luau_dir);
    let defs_path = luau_definitions_path();
    let exe_dest = bin_dir.join("luau-lsp.exe");

    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$headers = @{{ 'User-Agent' = 'VelumCode-2.0' }}
$rel = Invoke-RestMethod -Uri 'https://api.github.com/repos/JohnnyMorganz/luau-lsp/releases/latest' -Headers $headers
$asset = $rel.assets | Where-Object {{ $_.name -match 'win64\.zip$' }} | Select-Object -First 1
if (-not $asset) {{ $asset = $rel.assets | Where-Object {{ $_.name -match 'windows.*\.zip$' }} | Select-Object -First 1 }}
if (-not $asset) {{ throw 'Could not find Windows release zip for luau-lsp.' }}
$tmp = Join-Path $env:TEMP ('velum-luau-lsp-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tmp | Out-Null
try {{
    $zip = Join-Path $tmp 'luau-lsp.zip'
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -Headers $headers
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    $bin = Get-ChildItem -Path $tmp -Filter 'luau-lsp.exe' -Recurse | Select-Object -First 1
    if (-not $bin) {{ throw 'luau-lsp.exe not found inside downloaded archive.' }}
    Copy-Item $bin.FullName -Destination '{exe_dest}' -Force
}} finally {{
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}}
try {{
    Invoke-WebRequest -Uri 'https://raw.githubusercontent.com/JohnnyMorganz/luau-lsp/main/scripts/globalTypes.d.luau' -OutFile '{defs_path}' -Headers $headers
}} catch {{
    # Keep binary install successful even if Roblox type definitions download fails offline.
}}
Write-Output ("Installed " + $rel.tag_name)
"#,
        exe_dest = ps_escape(&exe_dest),
        defs_path = ps_escape(&defs_path),
    );
    let out = run_powershell(&script)?;
    if !exe_dest.is_file() {
        return Err("luau-lsp.exe was not written to the tools directory.".into());
    }
    let tag = out.lines().last().unwrap_or("luau-lsp").trim();
    if defs_path.is_file() {
        Ok(format!("{tag} + Roblox globalTypes.d.luau ready."))
    } else {
        Ok(format!("{tag} installed (Roblox definitions skipped)."))
    }
}

fn install_rust_analyzer() -> Result<String, String> {
    if find_on_path(&["rustup.exe", "rustup"]).is_some()
        && run_cmd("rustup", &["component", "add", "rust-analyzer"]).is_ok()
    {
        return Ok("Installed rust-analyzer via rustup.".into());
    }
    let exe_dest = managed_bin_dir().join("rust-analyzer.exe");
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$headers = @{{ 'User-Agent' = 'VelumCode-2.0' }}
$rel = Invoke-RestMethod -Uri 'https://api.github.com/repos/rust-lang/rust-analyzer/releases/latest' -Headers $headers
$asset = $rel.assets | Where-Object {{ $_.name -eq 'rust-analyzer-x86_64-pc-windows-msvc.zip' }} | Select-Object -First 1
if (-not $asset) {{ throw 'Could not find Windows rust-analyzer release zip.' }}
$tmp = Join-Path $env:TEMP ('velum-ra-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tmp | Out-Null
try {{
    $zip = Join-Path $tmp 'ra.zip'
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -Headers $headers
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    $bin = Get-ChildItem -Path $tmp -Filter 'rust-analyzer.exe' -Recurse | Select-Object -First 1
    if (-not $bin) {{ throw 'rust-analyzer.exe not found inside archive.' }}
    Copy-Item $bin.FullName -Destination '{exe_dest}' -Force
}} finally {{
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}}
Write-Output ("Installed rust-analyzer " + $rel.tag_name)
"#,
        exe_dest = ps_escape(&exe_dest),
    );
    let out = run_powershell(&script)?;
    Ok(out
        .lines()
        .last()
        .unwrap_or("Installed rust-analyzer.")
        .trim()
        .to_owned())
}

fn install_ts_lsp() -> Result<String, String> {
    let npm_dir = managed_npm_dir();
    let _ = std::fs::create_dir_all(&npm_dir);
    let npm = find_on_path(&["npm.cmd", "npm"])
        .ok_or_else(|| "Node.js / npm not found on PATH. Install Node.js first.".to_owned())?;
    let prefix = npm_dir.display().to_string();
    run_cmd_path(
        &npm,
        &[
            "install",
            "--no-audit",
            "--no-fund",
            "--prefix",
            &prefix,
            "typescript",
            "typescript-language-server",
        ],
    )?;
    Ok("Installed typescript-language-server into Velum tools.".into())
}

fn install_python_lsp() -> Result<String, String> {
    if let Some(uv) = find_on_path(&["uv.exe", "uv"]) {
        if run_cmd_path(&uv, &["tool", "install", "basedpyright"]).is_ok() {
            return Ok("Installed basedpyright via uv.".into());
        }
    }
    if let Some(py) = find_on_path(&["python.exe", "python", "py.exe"]) {
        if run_cmd_path(&py, &["-m", "pip", "install", "--user", "basedpyright"]).is_ok() {
            return Ok("Installed basedpyright via pip.".into());
        }
    }
    if let Some(npm) = find_on_path(&["npm.cmd", "npm"]) {
        let npm_dir = managed_npm_dir();
        let _ = std::fs::create_dir_all(&npm_dir);
        let prefix = npm_dir.display().to_string();
        run_cmd_path(
            &npm,
            &[
                "install",
                "--no-audit",
                "--no-fund",
                "--prefix",
                &prefix,
                "pyright",
            ],
        )?;
        return Ok("Installed pyright via npm into Velum tools.".into());
    }
    Err("Couldn't find uv, python/pip, or npm on PATH to install basedpyright/pyright.".into())
}

fn install_gopls() -> Result<String, String> {
    let go = find_on_path(&["go.exe", "go"])
        .ok_or_else(|| "Go toolchain (`go`) not found on PATH.".to_owned())?;
    run_cmd_path(&go, &["install", "golang.org/x/tools/gopls@latest"])?;
    Ok("Installed gopls@latest.".into())
}

fn install_clangd() -> Result<String, String> {
    let dest_root = tools_root().join("clangd");
    let _ = std::fs::create_dir_all(&dest_root);
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$headers = @{{ 'User-Agent' = 'VelumCode-2.0' }}
$rel = Invoke-RestMethod -Uri 'https://api.github.com/repos/clangd/clangd/releases/latest' -Headers $headers
$asset = $rel.assets | Where-Object {{ $_.name -match 'clangd-windows-.*\.zip$' }} | Select-Object -First 1
if (-not $asset) {{ throw 'Could not find Windows clangd zip.' }}
$tmp = Join-Path $env:TEMP ('velum-clangd-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tmp | Out-Null
try {{
    $zip = Join-Path $tmp 'clangd.zip'
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -Headers $headers
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    $inner = Get-ChildItem -Path $tmp -Directory | Select-Object -First 1
    if (-not $inner) {{ throw 'Unexpected clangd archive structure.' }}
    Copy-Item (Join-Path $inner.FullName '*') -Destination '{dest_root}' -Recurse -Force
}} finally {{
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}}
Write-Output ("Installed clangd " + $rel.tag_name)
"#,
        dest_root = ps_escape(&dest_root),
    );
    let out = run_powershell(&script)?;
    Ok(out
        .lines()
        .last()
        .unwrap_or("Installed clangd.")
        .trim()
        .to_owned())
}

fn install_zls() -> Result<String, String> {
    let exe_dest = managed_bin_dir().join("zls.exe");
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$headers = @{{ 'User-Agent' = 'VelumCode-2.0' }}
$rel = Invoke-RestMethod -Uri 'https://api.github.com/repos/zigtools/zls/releases/latest' -Headers $headers
$asset = $rel.assets | Where-Object {{ $_.name -match 'x86_64-windows\.zip$' }} | Select-Object -First 1
if (-not $asset) {{ throw 'Could not find Windows x86_64 zls release zip.' }}
$tmp = Join-Path $env:TEMP ('velum-zls-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tmp | Out-Null
try {{
    $zip = Join-Path $tmp 'zls.zip'
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -Headers $headers
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    $bin = Get-ChildItem -Path $tmp -Filter 'zls.exe' -Recurse | Select-Object -First 1
    if (-not $bin) {{ throw 'zls.exe not found inside archive.' }}
    Copy-Item $bin.FullName -Destination '{exe_dest}' -Force
}} finally {{
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}}
Write-Output ("Installed zls " + $rel.tag_name)
"#,
        exe_dest = ps_escape(&exe_dest),
    );
    let out = run_powershell(&script)?;
    Ok(out
        .lines()
        .last()
        .unwrap_or("Installed zls.")
        .trim()
        .to_owned())
}

fn install_csharp_ls() -> Result<String, String> {
    let dotnet = find_on_path(&["dotnet.exe", "dotnet"])
        .ok_or_else(|| ".NET SDK (`dotnet`) not found on PATH.".to_owned())?;
    let res = run_cmd_path(&dotnet, &["tool", "install", "--global", "csharp-ls"]);
    if res.is_err() {
        // Already installed? Try update.
        run_cmd_path(&dotnet, &["tool", "update", "--global", "csharp-ls"])?;
    }
    Ok("Installed csharp-ls via dotnet tool.".into())
}

fn install_wgsl_analyzer() -> Result<String, String> {
    if let Some(cargo) = find_on_path(&["cargo.exe", "cargo"]) {
        if run_cmd_path(&cargo, &["install", "--locked", "wgsl-analyzer"]).is_ok() {
            return Ok("Installed wgsl-analyzer via cargo install.".into());
        }
    }
    let exe_dest = managed_bin_dir().join("wgsl-analyzer.exe");
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$headers = @{{ 'User-Agent' = 'VelumCode-2.0' }}
$rel = Invoke-RestMethod -Uri 'https://api.github.com/repos/wgsl-analyzer/wgsl-analyzer/releases/latest' -Headers $headers
$asset = $rel.assets | Where-Object {{ $_.name -match 'windows.*\.zip$' -or $_.name -match 'win32-x64.*\.zip$' }} | Select-Object -First 1
if (-not $asset) {{ throw 'Could not find Windows wgsl-analyzer release zip (install Rust cargo to build from crates.io).' }}
$tmp = Join-Path $env:TEMP ('velum-wgsl-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tmp | Out-Null
try {{
    $zip = Join-Path $tmp 'wgsl.zip'
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -Headers $headers
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    $bin = Get-ChildItem -Path $tmp -Filter 'wgsl-analyzer.exe' -Recurse | Select-Object -First 1
    if (-not $bin) {{ throw 'wgsl-analyzer.exe not found inside archive.' }}
    Copy-Item $bin.FullName -Destination '{exe_dest}' -Force
}} finally {{
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}}
Write-Output ("Installed wgsl-analyzer " + $rel.tag_name)
"#,
        exe_dest = ps_escape(&exe_dest),
    );
    let out = run_powershell(&script)?;
    Ok(out
        .lines()
        .last()
        .unwrap_or("Installed wgsl-analyzer.")
        .trim()
        .to_owned())
}

fn find_binary(names: &[&str], extra_dirs: &[PathBuf]) -> Option<(PathBuf, &'static str)> {
    let managed = tools_root();
    for dir in extra_dirs {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                let source = if candidate.starts_with(&managed) {
                    "Velum Managed"
                } else {
                    "System"
                };
                return Some((candidate, source));
            }
        }
    }
    find_on_path(names).map(|p| (p, "PATH"))
}

fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn home_join(rel: &str) -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    base.join(rel)
}

fn ps_escape(path: &Path) -> String {
    path.display().to_string().replace('\'', "''")
}

fn run_powershell(script: &str) -> Result<String, String> {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ])
    .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("Failed to start PowerShell installer: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        return Err(if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            "Installer exited with an error.".into()
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_cmd(program: &str, args: &[&str]) -> Result<String, String> {
    run_cmd_path(Path::new(program), args)
}

fn run_cmd_path(program: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("Failed to run {}: {e}", program.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        return Err(if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("{} exited with status {}", program.display(), output.status)
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
