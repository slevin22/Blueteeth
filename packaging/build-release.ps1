<#
.SYNOPSIS
Builds a Roamba release on Windows (docs/packaging.md): the service and tray
in release mode, the firmware for every board, the installer, checksums and
an unsigned release manifest draft. Release work only: nothing day to day
calls this.

.PARAMETER OutDir
Where everything goes. Default: %USERPROFILE%\.cache\roamba\dist\<version>
(outside the synced folder).

.PARAMETER AllowMissingBoards
Finish with success even if Pico 2 W or Pico W firmware didn't build (they
are still reported). The Pimoroni board must always build.

.PARAMETER SkipFirmware
Don't build firmware (the installer then has none).

.PARAMETER SkipInstaller
Don't build the installer.

.EXAMPLE
packaging\build-release.ps1 -OutDir C:\temp\dist
#>
[CmdletBinding()]
param(
    [string]$OutDir,
    [switch]$AllowMissingBoards,
    [switch]$SkipFirmware,
    [switch]$SkipInstaller
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Repo = Split-Path -Parent $PSScriptRoot
$Boards = @('pimoroni', 'pico2_w', 'pico_w')   # firmware/CMakePresets.json
$Results = [ordered]@{}

function Get-CrateVersion([string]$Manifest) {
    $line = Select-String -Path $Manifest -Pattern '^version = "(.+)"$' | Select-Object -First 1
    if (-not $line) { throw "no version in $Manifest" }
    $line.Matches[0].Groups[1].Value
}

function Get-FirmwareVersion {
    $text = Get-Content -Raw (Join-Path $Repo 'firmware\CMakeLists.txt')
    $parts = foreach ($name in 'MAJOR', 'MINOR', 'PATCH') {
        if ($text -notmatch "set\(ROAMBA_VERSION_$name (\d+)\)") { throw "no ROAMBA_VERSION_$name in firmware\CMakeLists.txt" }
        $Matches[1]
    }
    $parts -join '.'
}

# Runs a program, its output to a log file; returns whether it succeeded.
function Invoke-Logged([string]$Log, [string]$Dir, [string]$Exe, [string[]]$Arguments) {
    # Native programs write progress to stderr: keep it as text, not errors.
    $ErrorActionPreference = 'Continue'
    Push-Location $Dir
    try {
        & $Exe @Arguments 2>&1 | ForEach-Object { "$_" } | Add-Content -Encoding utf8 $Log
        return ($LASTEXITCODE -eq 0)
    } catch {
        $_ | Out-String | Add-Content $Log
        return $false
    } finally {
        Pop-Location
    }
}

function Find-Iscc {
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    )
    foreach ($path in $candidates) { if ($path -and (Test-Path $path)) { return $path } }
    $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    return $null
}

# --- Versions -------------------------------------------------------------------
$Version = Get-CrateVersion (Join-Path $Repo 'service\Cargo.toml')
$TrayVersion = Get-CrateVersion (Join-Path $Repo 'tray\Cargo.toml')
if ($Version -ne $TrayVersion) {
    throw "service is $Version but tray is $($TrayVersion): give them the same version (docs/packaging.md)"
}
$FirmwareVersion = Get-FirmwareVersion
if (-not $OutDir) { $OutDir = Join-Path $env:USERPROFILE ".cache\roamba\dist\$Version" }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$Logs = Join-Path $OutDir 'logs'
$Stage = Join-Path $OutDir 'stage'
$FirmwareOut = Join-Path $OutDir 'firmware'
foreach ($dir in $Logs, $Stage) {
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    New-Item -ItemType Directory -Force $dir | Out-Null
}
Write-Host "Roamba $Version (firmware $FirmwareVersion) -> $OutDir"

# --- Service and tray -------------------------------------------------------------
$Target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $env:USERPROFILE '.cache\roamba\target-release' }
$env:CARGO_TARGET_DIR = $Target
foreach ($crate in @(@{ Dir = 'service'; Bin = 'roamba-service' }, @{ Dir = 'tray'; Bin = 'roamba-tray' })) {
    Write-Host "building $($crate.Bin)..."
    $ok = Invoke-Logged (Join-Path $Logs "$($crate.Bin).log") (Join-Path $Repo $crate.Dir) 'cargo' @('build', '--release', '--locked', '--bin', $crate.Bin)
    $Results[$crate.Bin] = if ($ok) { 'ok' } else { "FAILED (logs\$($crate.Bin).log)" }
    if (-not $ok) { throw "$($crate.Bin) didn't build; see $Logs\$($crate.Bin).log" }
    Copy-Item (Join-Path $Target "release\$($crate.Bin).exe") $Stage
}
Copy-Item (Join-Path $Repo 'packaging\LICENSE.txt') $Stage
$python = (Get-Command python3 -ErrorAction SilentlyContinue), (Get-Command python -ErrorAction SilentlyContinue) | Where-Object { $_ } | Select-Object -First 1
if (-not $python) { throw 'Python 3 is needed for the third-party licence list' }
$ok = Invoke-Logged (Join-Path $Logs 'licences.log') $Repo $python.Source @(
    'packaging\third-party-licenses.py', '--target', 'x86_64-pc-windows-msvc',
    '--out', (Join-Path $Stage 'THIRD-PARTY-LICENSES.txt'), 'service\Cargo.toml', 'tray\Cargo.toml')
$Results['licences'] = if ($ok) { 'ok' } else { 'FAILED (logs\licences.log)' }
if (-not $ok) { throw "the licence list failed; see $Logs\licences.log" }

# --- Firmware, every board --------------------------------------------------------
$MissingBoards = @()
if ($SkipFirmware) {
    $Results['firmware'] = 'skipped'
} else {
    if (Test-Path $FirmwareOut) { Remove-Item -Recurse -Force $FirmwareOut }
    foreach ($board in $Boards) {
        Write-Host "building firmware: $board..."
        $log = Join-Path $Logs "firmware-$board.log"
        $firmwareDir = Join-Path $Repo 'firmware'
        $ok = (Invoke-Logged $log $firmwareDir 'cmake' @('--preset', $board)) -and
              (Invoke-Logged $log $firmwareDir 'cmake' @('--build', '--preset', $board))
        $build = Join-Path $env:USERPROFILE ".cache\roamba\firmware\$board"
        $uf2 = Join-Path $build 'roamba_m4.uf2'
        if ($ok -and (Test-Path $uf2)) {
            $dest = Join-Path $FirmwareOut $board
            New-Item -ItemType Directory -Force $dest | Out-Null
            Copy-Item $uf2 $dest
            # The partition table is for RP2350 boards only; an RP2040 build
            # folder may still hold one from an older configuration.
            $table = Join-Path $build 'roamba_pt.uf2'
            $cache = Join-Path $build 'CMakeCache.txt'
            $rp2350 = (Test-Path $cache) -and (Select-String -Path $cache -Pattern '^PICO_PLATFORM:\w+=rp2350' -Quiet)
            if ($rp2350 -and (Test-Path $table)) { Copy-Item $table $dest }
            $Results["firmware $board"] = 'ok'
        } else {
            $why = if ($ok) { 'built, but no roamba_m4.uf2' } else { 'did not build' }
            $Results["firmware $board"] = "FAILED: $why (logs\firmware-$board.log)"
            $MissingBoards += $board
        }
    }
    if (Test-Path $FirmwareOut) { Copy-Item -Recurse $FirmwareOut (Join-Path $Stage 'firmware') }
}

# --- Installer ------------------------------------------------------------------------
$Setup = $null
if ($SkipInstaller) {
    $Results['installer'] = 'skipped'
} else {
    $iscc = Find-Iscc
    if (-not $iscc) {
        $Results['installer'] = 'FAILED: Inno Setup 6 not found (winget install JRSoftware.InnoSetup --scope user)'
    } else {
        Write-Host 'building the installer...'
        $ok = Invoke-Logged (Join-Path $Logs 'installer.log') $Repo $iscc @(
            '/Q', "/DAppVersion=$Version", "/DStageDir=$Stage", "/DOutputDir=$OutDir",
            (Join-Path $Repo 'packaging\windows\roamba.iss'))
        $Setup = Join-Path $OutDir "Roamba-$Version-setup.exe"
        $Results['installer'] = if ($ok -and (Test-Path $Setup)) { "ok: $Setup" } else { 'FAILED (logs\installer.log)' }
        if (-not ($ok -and (Test-Path $Setup))) { $Setup = $null }
    }
}

# --- Checksums and the manifest draft -------------------------------------------------
$sums = Get-ChildItem -Recurse -File $Stage, $OutDir -Include *.exe, *.uf2 |
    Where-Object { $_.FullName -notlike "$Logs*" } |
    Sort-Object FullName -Unique |
    ForEach-Object { '{0}  {1}' -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower(), $_.FullName.Substring($OutDir.Length + 1).Replace('\', '/') }
Set-Content -Encoding ascii (Join-Path $OutDir 'SHA256SUMS.txt') $sums
$manifest = [ordered]@{
    version          = $Version
    notes_url        = ''
    service_sha256   = (Get-FileHash -Algorithm SHA256 (Join-Path $Stage 'roamba-service.exe')).Hash.ToLower()
    firmware_version = $FirmwareVersion
}
$manifest | ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path $OutDir 'release-manifest.json')

# --- Summary ----------------------------------------------------------------------------
Write-Host ''
Write-Host "Roamba $Version, firmware $FirmwareVersion"
foreach ($key in $Results.Keys) { Write-Host ('  {0,-18} {1}' -f $key, $Results[$key]) }
Write-Host "  output             $OutDir"
Write-Host '  next               fill in notes_url in release-manifest.json and sign it (docs/releases.md);'
Write-Host '                     Linux packages: packaging/test-release.sh --firmware <output>/firmware (in WSL)'
$failed = $Results.Values | Where-Object { $_ -like 'FAILED*' }
if ($MissingBoards -contains 'pimoroni') {
    Write-Host 'The Pimoroni firmware must build for a release.' -ForegroundColor Red
    exit 1
}
if ($MissingBoards.Count -gt 0) {
    $text = "Firmware missing for: $($MissingBoards -join ', ') (see the logs)."
    if ($AllowMissingBoards) { Write-Host "$text Allowed by -AllowMissingBoards." -ForegroundColor Yellow }
    else { Write-Host "$text Fix them, or pass -AllowMissingBoards to release without them." -ForegroundColor Red; exit 1 }
}
$others = $failed | Where-Object { $_ -notlike 'FAILED: did not build*' -and $_ -notlike 'FAILED: built, but*' }
if ($others) { exit 1 }
exit 0
