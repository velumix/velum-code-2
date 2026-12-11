<# Builds dist\VelumCodeGPUI-Setup.exe: the release shell embedded in a
   one-file per-user installer (Setup.cs), compiled with the .NET Framework
   csc that ships with Windows. Run `cargo build --release` first.

   Version is read automatically from app\Cargo.toml and stamped into the
   installer assembly metadata, Windows manifest, and Add/Remove Programs.

   .\installer\build-installer.ps1
#>
$ErrorActionPreference = 'Stop'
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
Copy-Item $payload (Join-Path $obj 'payload.exe') -Force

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
    '/reference:Microsoft.CSharp.dll'
)

# Slim uninstaller first: the same program without embedded payload/logo,
# so the installed uninstall.exe is kilobytes, not a second copy of the app.
$slim = Join-Path $obj 'uninstall.exe'
& $csc @common "/out:$slim" (Join-Path $PSScriptRoot 'Setup.cs') $versionInfoCs
if ($LASTEXITCODE -ne 0) { throw "csc (uninstaller) failed with exit code $LASTEXITCODE" }

$out = Join-Path $dist 'VelumCodeGPUI-Setup.exe'
& $csc @common `
    "/resource:$(Join-Path $obj 'payload.exe'),payload.exe" `
    "/resource:$(Join-Path $root 'assets\velum.png'),logo.png" `
    "/resource:$slim,uninstall.exe" `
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

$sha = (Get-FileHash -Path $out -Algorithm SHA256).Hash.ToLowerInvariant()
$shaFile = "$out.sha256"
"$sha  VelumCodeGPUI-Setup.exe" | Set-Content -Path $shaFile -Encoding Ascii

"Built $out v$version ($([math]::Round((Get-Item $out).Length / 1MB, 1)) MB) sha256=$sha"
