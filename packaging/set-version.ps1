<#
.SYNOPSIS
    Sets Blueteeth's version everywhere it is written by hand (docs/releases.md).

.DESCRIPTION
    Changes the [package] version of the service, platform and tray crates, and the
    entries of those packages in the two Cargo.lock files, so cargo has no reason to
    rewrite a lock file. Nothing else changes: line endings stay, and the files are
    written as UTF-8 without a BOM. The firmware keeps its own version.

.PARAMETER Version
    The new version, as N.N.N, or N.N.N-dev.N for a dev build.

.PARAMETER WhatIf
    Only print what would change.

.EXAMPLE
    packaging/set-version.ps1 -Version 1.2.3
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [switch]$WhatIf
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# No leading zeros: cargo refuses them.
if ($Version -notmatch '\A(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}(-dev\.(0|[1-9][0-9]*))?\z') {
    throw "'$Version' is not a version of the form N.N.N or N.N.N-dev.N"
}

$Repo = Split-Path -Parent $PSScriptRoot

# The version line inside [package], before any other section.
$InManifest = '(?m)^(\[package\]\r?\n(?:(?!\[)[^\n]*\n)*?version = ")([^"\r\n]*)(?=")'

# The version line of one of our own packages in a lock file.
function Get-LockPattern([string]$Package) {
    '(?m)^(name = "' + [regex]::Escape($Package) + '"\r?\nversion = ")([^"\r\n]*)(?=")'
}

$Places = @(
    @{ File = 'service\Cargo.toml'; Name = 'blueteeth-service'; Pattern = $InManifest }
    @{ File = 'service\platform\Cargo.toml'; Name = 'blueteeth-platform'; Pattern = $InManifest }
    @{ File = 'tray\Cargo.toml'; Name = 'blueteeth-tray'; Pattern = $InManifest }
    @{ File = 'service\Cargo.lock'; Name = 'blueteeth-service'; Pattern = Get-LockPattern 'blueteeth-service' }
    @{ File = 'service\Cargo.lock'; Name = 'blueteeth-platform'; Pattern = Get-LockPattern 'blueteeth-platform' }
    @{ File = 'tray\Cargo.lock'; Name = 'blueteeth-tray'; Pattern = Get-LockPattern 'blueteeth-tray' }
    @{ File = 'tray\Cargo.lock'; Name = 'blueteeth-platform'; Pattern = Get-LockPattern 'blueteeth-platform' }
)

# Work out every change before writing any, so a surprise leaves all files as they were.
$texts = [ordered]@{}
$changes = @()
foreach ($place in $Places) {
    $path = Join-Path $Repo $place.File
    if (-not $texts.Contains($path)) { $texts[$path] = [IO.File]::ReadAllText($path) }
    $found = [regex]::Matches($texts[$path], $place.Pattern)
    if ($found.Count -ne 1) {
        throw "$($place.File): expected one version of $($place.Name), found $($found.Count)"
    }
    $old = $found[0].Groups[2]
    if ($old.Value -ceq $Version) { continue }
    $texts[$path] = $texts[$path].Remove($old.Index, $old.Length).Insert($old.Index, $Version)
    $changes += @{ Path = $path; Line = "$($place.File): $($place.Name) $($old.Value) -> $Version" }
}

if ($changes.Count -eq 0) {
    Write-Host "Already $Version everywhere."
    return
}

if (-not $WhatIf) {
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    foreach ($path in @($changes | ForEach-Object { $_.Path } | Sort-Object -Unique)) {
        [IO.File]::WriteAllText($path, $texts[$path], $utf8)
    }
}

$lead = if ($WhatIf) { 'Would change' } else { 'Changed' }
foreach ($change in $changes) { Write-Host "$lead $($change.Line)" }
