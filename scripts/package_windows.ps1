<#
.SYNOPSIS
  Build and package a portable Windows x64 distribution of ilanaVisual + Ableton Live Tap VST3.
.DESCRIPTION
  Compiles release binaries for `ilanaVisual` (`mosh-app`) and `mosh_tap.dll` (`mosh-tap`),
  bundles the VST3 plugin (`ilanaVisual Tap.vst3`), copies font assets and README, and creates
  both a portable directory (`dist/ilanaVisual-win64`) and a zip archive (`dist/ilanaVisual-win64.zip`).
#>
param(
    [string]$OutDir = "dist\ilanaVisual-win64",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$NativeDir = Join-Path $RepoRoot "native"
$Dest = Join-Path $RepoRoot $OutDir

if (-not $SkipBuild) {
    Write-Host "==> Building release binaries (ilanaVisual + mosh-tap)..." -ForegroundColor Cyan
    Push-Location $NativeDir
    try {
        cargo build --release -p mosh-app -p mosh-tap
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
}

$ExePath = Join-Path $NativeDir "target\release\ilanaVisual.exe"
$TapDll = Join-Path $NativeDir "target\release\mosh_tap.dll"
if (-not (Test-Path $ExePath)) { throw "Missing binary: $ExePath" }
if (-not (Test-Path $TapDll)) { throw "Missing plugin DLL: $TapDll" }

Write-Host "==> Assembling portable package in $Dest..." -ForegroundColor Cyan
if (Test-Path $Dest) { Remove-Item -Recurse -Force $Dest }
New-Item -ItemType Directory -Force -Path $Dest | Out-Null

Copy-Item $ExePath (Join-Path $Dest "ilanaVisual.exe")
Copy-Item $TapDll (Join-Path $Dest "mosh_tap.dll")

# Standard VST3 bundle layout so users (or the in-app installer) can drop it straight into
# C:\Program Files\Common Files\VST3\ or %LOCALAPPDATA%\Programs\Common\VST3\.
$Vst3Bin = Join-Path $Dest "AbletonPlugin\ilanaVisual Tap.vst3\Contents\x86_64-win"
New-Item -ItemType Directory -Force -Path $Vst3Bin | Out-Null
Copy-Item $TapDll (Join-Path $Vst3Bin "ilanaVisual Tap.vst3")

$FontsSrc = Join-Path $NativeDir "assets\fonts"
if (Test-Path $FontsSrc) {
    Copy-Item -Recurse $FontsSrc (Join-Path $Dest "fonts")
}
$ReadmeSrc = Join-Path $RepoRoot "README.md"
if (Test-Path $ReadmeSrc) {
    Copy-Item $ReadmeSrc (Join-Path $Dest "README.md")
}

$InstallScript = @'
$ErrorActionPreference = "Stop"
$src = Join-Path $PSScriptRoot "AbletonPlugin\ilanaVisual Tap.vst3"
$targets = @(
    (Join-Path $env:ProgramFiles "Common Files\VST3\ilanaVisual Tap.vst3"),
    (Join-Path $env:LOCALAPPDATA "Programs\Common\VST3\ilanaVisual Tap.vst3")
)
foreach ($dst in $targets) {
    try {
        $parent = Split-Path -Parent $dst
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
        if (Test-Path $dst) { Remove-Item -Recurse -Force $dst }
        Copy-Item -Recurse $src $dst
        Write-Host "Installed Ableton Tap VST3 to: $dst" -ForegroundColor Green
        Write-Host "Open Ableton Live -> Preferences -> Plug-Ins -> Rescan, then drop 'ilanaVisual Tap' on Master."
        exit 0
    } catch {
        Write-Warning "Could not write to $dst ($($_.Exception.Message)); trying user VST3 folder..."
    }
}
throw "Failed to install ilanaVisual Tap.vst3"
'@
Set-Content -LiteralPath (Join-Path $Dest "Install-Ableton-Tap.ps1") -Value $InstallScript

$ZipPath = "$Dest.zip"
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Compress-Archive -Path "$Dest\*" -DestinationPath $ZipPath

$SizeMb = [math]::Round((Get-Item $ZipPath).Length / 1MB, 2)
Write-Host "==> Done! Package ready: $ZipPath ($SizeMb MB)" -ForegroundColor Green
