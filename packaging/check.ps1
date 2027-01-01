<#
.SYNOPSIS
    Runs only the checks that the changed files need (docs/CODING_STANDARDS.md section 4).

.DESCRIPTION
    Changed files are those between the base and HEAD, plus the uncommitted ones.
    Tests don't run unless asked for with -Tests: run only the tests that cover a change.
    CARGO_TARGET_DIR is used as the environment has it.

.PARAMETER Base
    The git ref to compare with.

.PARAMETER All
    Check everything, whatever changed, with all the tests of the service and tray.

.PARAMETER Tests
    A test name filter. Runs `cargo test --workspace -- <filter>` in service/.

.PARAMETER Firmware
    Run the firmware commands. Without it they are only printed.

.EXAMPLE
    packaging/check.ps1 -Tests web::token
#>
[CmdletBinding()]
param(
    [string]$Base = 'main',
    [switch]$All,
    [string]$Tests,
    [switch]$Firmware
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Repo = Split-Path -Parent $PSScriptRoot
$Results = [ordered]@{}

# =============================================================================
# Helpers
# =============================================================================

function Get-ChangedFiles {
    $committed = @(& git -C $Repo -c core.quotepath=off diff --name-only --no-renames "$Base...HEAD")
    if ($LASTEXITCODE -ne 0) { throw "git diff against '$Base' failed" }
    $status = @(& git -C $Repo -c core.quotepath=off status --porcelain --no-renames --untracked-files=all)
    if ($LASTEXITCODE -ne 0) { throw 'git status failed' }
    # A status line is two state letters, a space, then the path.
    $uncommitted = @($status | ForEach-Object { $_.Substring(3).Trim('"') })
    @($committed + $uncommitted | Sort-Object -Unique)
}

# Runs one command in a folder of the repository and notes how it went.
function Invoke-Check([string]$Name, [string]$Folder, [scriptblock]$Command) {
    Push-Location (Join-Path $Repo $Folder)
    $ok = $false
    try {
        # A tool's messages on stderr are not failures. Its exit code says.
        $ErrorActionPreference = 'Continue'
        $global:LASTEXITCODE = 0
        & $Command | Out-Host
        $ok = $? -and ($LASTEXITCODE -eq 0)
    }
    catch {
        Write-Host $_
    }
    finally {
        Pop-Location
    }
    Add-Result $Name $ok
}

function Add-Result([string]$Name, [bool]$Ok) {
    $word = if ($Ok) { 'OK' } else { 'FAILED' }
    $Results[$Name] = $word
    Write-Host "$word  $Name"
}

# Every file of the window must be named in assets.rs, or the service lacks it.
function Test-Assets {
    $web = Join-Path $Repo 'service\web'
    $list = Get-Content -Raw (Join-Path $Repo 'service\src\web\assets.rs')
    $missing = @(Get-ChildItem -LiteralPath $web -Recurse -File | ForEach-Object {
            $_.FullName.Substring($web.Length + 1).Replace('\', '/')
        } | Where-Object { -not $list.Contains("asset!(`"$_`",") })
    foreach ($path in $missing) { Write-Host "not in service/src/web/assets.rs: $path" }
    Add-Result 'window: every file is in assets.rs' ($missing.Count -eq 0)
}

# =============================================================================
# What changed
# =============================================================================

$changed = @()
if (-not $All) { $changed = @(Get-ChangedFiles) }

# service/ and the crates in it, but not the window's files.
$service = $All -or [bool]$Tests -or
    @($changed -match '^service/(?!web/|README)').Count -gt 0
$tray = $All -or @($changed -like 'tray/*').Count -gt 0
$window = $All -or @($changed -like 'service/web/*').Count -gt 0
$nodes = $All -or @($changed -like 'firmware/*').Count -gt 0

if (-not ($service -or $tray -or $window -or $nodes)) {
    Write-Host 'Nothing to check.'
    exit 0
}

# =============================================================================
# Checks
# =============================================================================

if ($service) {
    Invoke-Check 'service: format' 'service' { cargo fmt --all --check }
    Invoke-Check 'service: lints' 'service' { cargo clippy --all-targets '--' -D warnings }
    if ($Tests) { Invoke-Check "service: tests '$Tests'" 'service' { cargo test --workspace '--' $Tests } }
    elseif ($All) { Invoke-Check 'service: tests' 'service' { cargo test --workspace } }
}

if ($tray) {
    Invoke-Check 'tray: format' 'tray' { cargo fmt --check }
    Invoke-Check 'tray: lints' 'tray' { cargo clippy --all-targets '--' -D warnings }
    if ($All) { Invoke-Check 'tray: tests' 'tray' { cargo test --locked } }
    Invoke-Check 'tray: lints for Linux' 'tray' { cargo clippy --target x86_64-unknown-linux-gnu --lib --bins '--' -D warnings }
}

if ($window) {
    $scripts = if ($All) {
        @(Get-ChildItem -LiteralPath (Join-Path $Repo 'service\web') -Recurse -File -Filter '*.js' | ForEach-Object { $_.FullName })
    }
    else {
        # A deleted file is in the list too, and has nothing to check.
        @($changed -like 'service/web/*.js' | ForEach-Object { Join-Path $Repo $_ } | Where-Object { Test-Path -LiteralPath $_ })
    }
    foreach ($script in $scripts) {
        $short = $script.Substring($Repo.Length + 1).Replace('\', '/')
        Invoke-Check "window: syntax of $short" '.' { node --check $script }
    }
    Test-Assets
    Invoke-Check 'window: tests' '.' { node --test 'service/web-tests/window.test.mjs' }
}

if ($nodes) {
    if ($Firmware) {
        Invoke-Check 'firmware: host tests, configure' 'firmware\tests' { cmake --preset host }
        Invoke-Check 'firmware: host tests, build' 'firmware\tests' { cmake --build --preset host }
        Invoke-Check 'firmware: host tests, run' 'firmware\tests' { ctest --preset host }
        Invoke-Check 'firmware: pimoroni build' 'firmware' { cmake --build --preset pimoroni }
    }
    else {
        Write-Host 'Firmware changed. Not run here (use -Firmware), so run:'
        Write-Host '  cd firmware/tests; cmake --preset host; cmake --build --preset host; ctest --preset host'
        Write-Host '  cd firmware; cmake --build --preset pimoroni'
    }
}

$failed = @($Results.Values | Where-Object { $_ -eq 'FAILED' }).Count
if ($failed -gt 0) {
    Write-Host "$failed of $($Results.Count) checks failed."
    exit 1
}
exit 0
