<# Builds dist\VelumCodeGPUI-Setup.exe: the release shell embedded in a
   one-file per-user installer (Setup.cs), compiled with the .NET Framework
   csc that ships with Windows. Run `cargo build --release` first.

   .\installer\build-installer.ps1
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$payload = Join-Path $root 'target\release\velum-gpui-spike.exe'
if (-not (Test-Path $payload)) { throw "Release build not found: $payload (run cargo build --release first)" }

$obj = Join-Path $PSScriptRoot 'obj'
$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $obj, $dist | Out-Null
Copy-Item $payload (Join-Path $obj 'payload.exe') -Force

$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path $csc)) { throw "csc.exe not found at $csc" }

$common = @(
    '/nologo', '/target:winexe', '/platform:x64', '/optimize',
    "/win32icon:$(Join-Path $root 'assets\velum.ico')",
    "/win32manifest:$(Join-Path $PSScriptRoot 'setup.manifest')",
    '/reference:System.Windows.Forms.dll',
    '/reference:System.Drawing.dll',
    '/reference:Microsoft.CSharp.dll'
)

# Slim uninstaller first: the same program without embedded payload/logo,
# so the installed uninstall.exe is kilobytes, not a second copy of the app.
$slim = Join-Path $obj 'uninstall.exe'
& $csc @common "/out:$slim" (Join-Path $PSScriptRoot 'Setup.cs')
if ($LASTEXITCODE -ne 0) { throw "csc (uninstaller) failed with exit code $LASTEXITCODE" }

$out = Join-Path $dist 'VelumCodeGPUI-Setup.exe'
& $csc @common `
    "/resource:$(Join-Path $obj 'payload.exe'),payload.exe" `
    "/resource:$(Join-Path $root 'assets\velum.png'),logo.png" `
    "/resource:$slim,uninstall.exe" `
    "/out:$out" `
    (Join-Path $PSScriptRoot 'Setup.cs')
if ($LASTEXITCODE -ne 0) { throw "csc (setup) failed with exit code $LASTEXITCODE" }
"Built $out ($([math]::Round((Get-Item $out).Length / 1MB, 1)) MB)"
