<# Builds dist\VelumCodeGPUI-Setup.exe: the release shell embedded in a
   one-file per-user installer (Setup.cs), compiled with the .NET Framework
   csc that ships with Windows. Run `cargo build --release` first.

   Version is read automatically from app\Cargo.toml and stamped into the
   installer assembly metadata, Windows manifest, and Add/Remove Programs.

   When -CertPath (or $env:WINDOWS_SIGNING_CERT_PATH) is provided, signs
   payload.exe, uninstall.exe, and VelumCodeGPUI-Setup.exe with Authenticode
   (SHA-256 + RFC 3161 timestamp) and verifies each signature with signtool
   before computing the final .sha256 digest.

   .\app\installer\build-installer.ps1 [-CertPath <pfx>] [-CertPassword <pw>] [-RequireSigning]
#>
param(
    [string]$CertPath = $env:WINDOWS_SIGNING_CERT_PATH,
    [string]$CertPassword = $env:WINDOWS_SIGNING_CERT_PASSWORD,
    [string]$TimestampUrl = $(if ($env:WINDOWS_SIGNING_TIMESTAMP_URL) { $env:WINDOWS_SIGNING_TIMESTAMP_URL } else { 'http://timestamp.digicert.com' }),
    [switch]$RequireSigning
)
$ErrorActionPreference = 'Stop'

function Find-SignTool {
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    if (Test-Path $kitsRoot) {
        $found = Get-ChildItem -Path $kitsRoot -Filter 'signtool.exe' -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    throw "signtool.exe not found in PATH or Windows Kits 10 SDK."
}

$shouldSign = -not [string]::IsNullOrWhiteSpace($CertPath)
if ($RequireSigning -and -not $shouldSign) {
    throw "Authenticode signing is required (-RequireSigning) but no certificate path was provided (set WINDOWS_SIGNING_CERT_PATH or pass -CertPath)."
}
$signTool = $null
if ($shouldSign) {
    if (-not (Test-Path $CertPath)) {
        throw "Authenticode certificate not found at: $CertPath"
    }
    if ([string]::IsNullOrWhiteSpace($CertPassword)) {
        throw "Authenticode certificate password is required (set WINDOWS_SIGNING_CERT_PASSWORD or pass -CertPassword)."
    }
    $signTool = Find-SignTool
}

function Invoke-AuthenticodeSign([string]$FilePath) {
    if (-not $shouldSign) { return }
    & $signTool sign /fd SHA256 /tr $TimestampUrl /td SHA256 /f $CertPath /p $CertPassword $FilePath
    if ($LASTEXITCODE -ne 0) {
        throw "signtool sign failed for $FilePath (exit code $LASTEXITCODE)"
    }
    & $signTool verify /pa /v $FilePath | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "signtool verify /pa failed for $FilePath (exit code $LASTEXITCODE)"
    }
    $sig = Get-AuthenticodeSignature -FilePath $FilePath
    if ($sig.Status -ne 'Valid') {
        throw "Get-AuthenticodeSignature returned '$($sig.Status)' for $FilePath ($($sig.StatusMessage))"
    }
    Write-Host "Authenticode signed & verified: $(Split-Path $FilePath -Leaf) ($($sig.SignerCertificate.Subject))"
}
$root = Split-Path $PSScriptRoot -Parent
$workspaceRoot = Split-Path $root -Parent
$payload = Join-Path $workspaceRoot 'target\release\velum-code-2.exe'
if (-not (Test-Path $payload)) {
    $fallback = Join-Path $root 'target\release\velum-code-2.exe'
    if (Test-Path $fallback) { $payload = $fallback }
}
if (-not (Test-Path $payload)) { throw "Release build not found: $payload (run cargo build --release first)" }

# Read package version from app\Cargo.toml so installer version never drifts.
$cargoToml = Get-Content (Join-Path $root 'Cargo.toml') -Raw
$verMatch = [regex]::Match($cargoToml, '(?m)^\s*version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) { throw "Could not find package version in Cargo.toml" }
$version = $verMatch.Groups[1].Value.Trim()
$coreVer = ($version -split '[-+]')[0]
$verParts = @($coreVer -split '\.')
while ($verParts.Count -lt 4) { $verParts += '0' }
$winVer = ($verParts[0..3] -join '.')

$obj = Join-Path $PSScriptRoot 'obj'
$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $obj, $dist | Out-Null
$payloadObj = Join-Path $obj 'payload.exe'
Copy-Item $payload $payloadObj -Force
Invoke-AuthenticodeSign $payloadObj

# Stamp assembly metadata and manifest with the Cargo.toml version.
$versionInfoCs = Join-Path $obj 'VersionInfo.cs'
@"
using System.Reflection;
[assembly: AssemblyTitle("Velum Code (GPUI) Setup")]
[assembly: AssemblyProduct("Velum Code (GPUI)")]
[assembly: AssemblyCompany("Velumix")]
[assembly: AssemblyVersion("$winVer")]
[assembly: AssemblyFileVersion("$winVer")]
[assembly: AssemblyInformationalVersion("$version")]
"@ | Set-Content -Path $versionInfoCs -Encoding UTF8

$manifestOut = Join-Path $obj 'setup.manifest'
$manifestRaw = Get-Content (Join-Path $PSScriptRoot 'setup.manifest') -Raw
$manifestRaw = [regex]::Replace($manifestRaw, '(<\?xml\s+version=")[^"]+(")', '${1}1.0${2}')
$manifestRaw = [regex]::Replace($manifestRaw, '(<assemblyIdentity\s+version=")[0-9\.]+(")', "`${1}$winVer`${2}")
[System.IO.File]::WriteAllText($manifestOut, $manifestRaw, [System.Text.UTF8Encoding]::new($false))

# Hard-validate manifest XML before compiling so a malformed manifest can never ship.
$manifestXml = New-Object System.Xml.XmlDocument
$manifestXml.Load($manifestOut)
$xmlDecl = $manifestXml.FirstChild -as [System.Xml.XmlDeclaration]
if (-not $xmlDecl -or $xmlDecl.Version -ne '1.0') {
    throw "Invalid XML declaration in $manifestOut (expected version='1.0')"
}
$asmId = $manifestXml.DocumentElement.GetElementsByTagName('assemblyIdentity')[0]
if (-not $asmId -or $asmId.GetAttribute('version') -ne $winVer) {
    throw "Expected assemblyIdentity version='$winVer' in $manifestOut"
}

$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path $csc)) { throw "csc.exe not found at $csc" }

$common = @(
    '/nologo', '/target:winexe', '/platform:x64', '/optimize',
    "/win32icon:$(Join-Path $root 'assets\velum.ico')",
    "/win32manifest:$manifestOut",
    '/reference:System.Windows.Forms.dll',
    '/reference:System.Drawing.dll',
    '/reference:System.IO.Compression.dll',
    '/reference:System.IO.Compression.FileSystem.dll',
    '/reference:Microsoft.CSharp.dll'
)

# Optionally bundle Velum Forge (clean source tree without .venv / projects / .git)
# so fresh Windows installs ship with Forge ready out of the box.
$forgeZip = Join-Path $obj 'velum-forge.zip'
if (Test-Path $forgeZip) { Remove-Item $forgeZip -Force }
$forgeSrc = Join-Path $workspaceRoot 'velum-forge'
if (-not (Test-Path (Join-Path $forgeSrc 'velum_forge\studio_server.py'))) {
    try {
        & git -C $workspaceRoot submodule update --init --depth 1 velum-forge 2>$null
    } catch {}
}
if (-not (Test-Path (Join-Path $forgeSrc 'velum_forge\studio_server.py'))) {
    $forgeCloneTmp = Join-Path $obj 'forge-src-clone'
    if (Test-Path $forgeCloneTmp) { Remove-Item $forgeCloneTmp -Recurse -Force }
    try {
        & git clone --branch main --depth 1 https://github.com/velumix/velum-forge.git $forgeCloneTmp 2>$null
        if (Test-Path (Join-Path $forgeCloneTmp 'velum_forge\studio_server.py')) {
            $forgeSrc = $forgeCloneTmp
        }
    } catch {}
}
$forgeResourceArgs = @()
if (Test-Path (Join-Path $forgeSrc 'velum_forge\studio_server.py')) {
    $forgeStage = Join-Path $obj 'forge-stage'
    if (Test-Path $forgeStage) { Remove-Item $forgeStage -Recurse -Force }
    New-Item -ItemType Directory -Force $forgeStage | Out-Null

    $skipDirs = @('.git', '.venv', '__pycache__', '.pytest_cache', 'projects', 'dist', 'build', '.mypy_cache')
    $stack = New-Object System.Collections.Generic.Stack[string]
    $stack.Push($forgeSrc)
    while ($stack.Count -gt 0) {
        $cur = $stack.Pop()
        $rel = $cur.Substring($forgeSrc.Length).TrimStart('\', '/')
        $dst = if ([string]::IsNullOrEmpty($rel)) { $forgeStage } else { Join-Path $forgeStage $rel }
        New-Item -ItemType Directory -Force $dst | Out-Null
        foreach ($d in Get-ChildItem -Path $cur -Directory -Force -ErrorAction SilentlyContinue) {
            if ($skipDirs -contains $d.Name) { continue }
            $stack.Push($d.FullName)
        }
        foreach ($f in Get-ChildItem -Path $cur -File -Force -ErrorAction SilentlyContinue) {
            if ($f.Extension -in @('.pyc', '.pyo')) { continue }
            if ($f.Name -eq '.git') { continue }
            Copy-Item -Path $f.FullName -Destination (Join-Path $dst $f.Name) -Force
        }
    }

    # Record current Velum Forge commit SHA so startup auto-update knows the bundled baseline.
    try {
        $forgeSha = (& git -C $forgeSrc rev-parse HEAD 2>$null)
        if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace($forgeSha)) {
            [System.IO.File]::WriteAllText((Join-Path $forgeStage '.velum-forge-commit'), $forgeSha.Trim(), [System.Text.UTF8Encoding]::new($false))
        }
    } catch {}

    Compress-Archive -Path (Join-Path $forgeStage '*') -DestinationPath $forgeZip -CompressionLevel Optimal -Force
    $forgeResourceArgs = @("/resource:$forgeZip,velum-forge.zip")
    Write-Host "Bundled Velum Forge payload: $([math]::Round((Get-Item $forgeZip).Length / 1KB, 1)) KB"
}

# Slim uninstaller first: the same program without embedded payload/logo,
# so the installed uninstall.exe is kilobytes, not a second copy of the app.
$slim = Join-Path $obj 'uninstall.exe'
& $csc @common "/out:$slim" (Join-Path $PSScriptRoot 'Setup.cs') $versionInfoCs
if ($LASTEXITCODE -ne 0) { throw "csc (uninstaller) failed with exit code $LASTEXITCODE" }
Invoke-AuthenticodeSign $slim

$vbdResourceArgs = @()
$vbdExe = Join-Path $workspaceRoot 'target\release\vbd.exe'
if (-not (Test-Path $vbdExe)) {
    $cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    if ($cargoCmd) {
        try {
            & cargo build --release -p velum-code --bin vbd --manifest-path (Join-Path $workspaceRoot 'Cargo.toml')
        } catch {}
    }
}
if (Test-Path $vbdExe) {
    $vbdObj = Join-Path $obj 'vbd.exe'
    Copy-Item $vbdExe $vbdObj -Force
    Invoke-AuthenticodeSign $vbdObj
    $vbdResourceArgs = @("/resource:$vbdObj,vbd.exe")
}

$out = Join-Path $dist 'VelumCodeGPUI-Setup.exe'
& $csc @common `
    "/resource:$payloadObj,payload.exe" `
    "/resource:$(Join-Path $root 'assets\velum.png'),logo.png" `
    "/resource:$slim,uninstall.exe" `
    @forgeResourceArgs `
    @vbdResourceArgs `
    "/out:$out" `
    (Join-Path $PSScriptRoot 'Setup.cs') $versionInfoCs
if ($LASTEXITCODE -ne 0) { throw "csc (setup) failed with exit code $LASTEXITCODE" }

# Verify embedded Windows SxS activation context on both binaries using kernel32!CreateActCtxW.
if (-not ('VelumSxsCheck' -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;

public static class VelumSxsCheck {
    private const uint ACTCTX_FLAG_RESOURCE_NAME_VALID = 0x00000008;

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ACTCTX {
        public uint cbSize;
        public uint dwFlags;
        public string lpSource;
        public ushort wProcessorArchitecture;
        public ushort wLangId;
        public string lpAssemblyDirectory;
        public IntPtr lpResourceName;
        public string lpApplicationName;
        public IntPtr hModule;
    }

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateActCtxW(ref ACTCTX pActCtx);

    [DllImport("kernel32.dll")]
    private static extern void ReleaseActCtx(IntPtr hActCtx);

    public static void VerifyExeManifest(string exePath) {
        var ctx = new ACTCTX {
            cbSize = (uint)Marshal.SizeOf(typeof(ACTCTX)),
            dwFlags = ACTCTX_FLAG_RESOURCE_NAME_VALID,
            lpSource = exePath,
            lpResourceName = (IntPtr)1
        };
        IntPtr h = CreateActCtxW(ref ctx);
        if (h == new IntPtr(-1)) {
            int err = Marshal.GetLastWin32Error();
            throw new InvalidOperationException("Windows SxS manifest validation failed for " + exePath + " (Win32 error " + err + ")");
        }
        ReleaseActCtx(h);
    }
}
"@
}
[VelumSxsCheck]::VerifyExeManifest($slim)
[VelumSxsCheck]::VerifyExeManifest($out)
Invoke-AuthenticodeSign $out

# Compute SHA-256 AFTER Authenticode signing so the published digest matches the signed binary.
$sha = (Get-FileHash -Path $out -Algorithm SHA256).Hash.ToLowerInvariant()
$shaFile = "$out.sha256"
"$sha  VelumCodeGPUI-Setup.exe" | Set-Content -Path $shaFile -Encoding Ascii

$signNote = if ($shouldSign) { "signed=true" } else { "signed=false" }
"Built $out v$version ($([math]::Round((Get-Item $out).Length / 1MB, 1)) MB) $signNote sha256=$sha"
