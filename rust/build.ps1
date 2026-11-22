# Builds rust\dist\Keystrap.exe and rust\dist\Keystrap.Updater.exe using Cargo.
# Usage: powershell -ExecutionPolicy Bypass -File rust\build.ps1 [-Public] [-CopyToRootDist]
param([switch]$Public, [switch]$CopyToRootDist)
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
$rustDir = $PSScriptRoot
$dist = Join-Path $rustDir 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null

# Ensure cargo is on PATH
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path $cargoBin) {
    $env:PATH = "$cargoBin;$env:PATH"
}

# --- version: version.txt ("1.5.7") is the single source of truth ---
$version = (Get-Content (Join-Path $root 'version.txt') -TotalCount 1).Trim()
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "version.txt should read like 1.5.7, not '$version'" }

# Keep APP_VERSION in keystrap.html in sync
$htmlPath = Join-Path $root 'keystrap.html'
$html = [IO.File]::ReadAllText($htmlPath)
$stamped = $html -replace "const APP_VERSION = '[^']*';", "const APP_VERSION = 'v$version';"
if ($stamped -ne $html) { [IO.File]::WriteAllText($htmlPath, $stamped, (New-Object Text.UTF8Encoding $false)) }

# Public build environment flag for build.rs
if ($Public) {
    $env:KEYSTRAP_PUBLIC_BUILD = '1'
} else {
    Remove-Item Env:\KEYSTRAP_PUBLIC_BUILD -ErrorAction SilentlyContinue
}

Push-Location $rustDir
try {
    & cargo build --release --offline
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}

$targetRelease = Join-Path $rustDir 'target\release'
Copy-Item (Join-Path $targetRelease 'Keystrap.exe') (Join-Path $dist 'Keystrap.exe') -Force
Copy-Item (Join-Path $targetRelease 'Keystrap_Updater.exe') (Join-Path $dist 'Keystrap.Updater.exe') -Force

if ($CopyToRootDist) {
    $rootDist = Join-Path $root 'dist'
    New-Item -ItemType Directory -Force $rootDist | Out-Null
    Copy-Item (Join-Path $dist 'Keystrap.exe') (Join-Path $rootDist 'Keystrap.exe') -Force
    Copy-Item (Join-Path $dist 'Keystrap.Updater.exe') (Join-Path $rootDist 'Keystrap.Updater.exe') -Force
}

Get-ChildItem $dist | Select-Object Name, Length
