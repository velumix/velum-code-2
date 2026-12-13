param(
    [switch]$Release,
    [switch]$Install
)

$ErrorActionPreference = "Stop"
$Root = $PSScriptRoot
$Sdk = Join-Path $env:LOCALAPPDATA "Android\Sdk"
$Ndk = Get-ChildItem (Join-Path $Sdk "ndk") | Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty FullName

if (-not $Ndk) {
    throw "Android NDK not found under $Sdk\ndk"
}

$env:ANDROID_HOME = $Sdk
$env:ANDROID_NDK_HOME = $Ndk

Write-Host "==> Building libvelum_mobile_gpui.so (arm64-v8a) with NDK: $Ndk" -ForegroundColor Cyan
Push-Location $Root
try {
    $ndkArgs = @("ndk", "-t", "arm64-v8a", "-P", "26", "-o", "android/app/src/main/jniLibs", "build")
    if ($Release) { $ndkArgs += "--release" }
    & cargo @ndkArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo ndk build failed" }

    Write-Host "==> Packaging Android APK via Gradle..." -ForegroundColor Cyan
    Push-Location (Join-Path $Root "android")
    try {
        $task = if ($Release) { "assembleRelease" } else { "assembleDebug" }
        & .\gradlew.bat $task
        if ($LASTEXITCODE -ne 0) { throw "Gradle $task failed" }
    } finally {
        Pop-Location
    }

    $apk = if ($Release) {
        Join-Path $Root "android\app\build\outputs\apk\release\app-release-unsigned.apk"
    } else {
        Join-Path $Root "android\app\build\outputs\apk\debug\app-debug.apk"
    }
    Write-Host "==> APK ready: $apk" -ForegroundColor Green

    if ($Install) {
        Write-Host "==> Installing via adb..." -ForegroundColor Cyan
        & adb install -r $apk
        & adb reverse tcp:42891 tcp:42891
        Write-Host "==> Installed & USB reverse port 42891 forwarded!" -ForegroundColor Green
    }
} finally {
    Pop-Location
}
