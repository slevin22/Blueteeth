<#
.SYNOPSIS
Builds the dev channel's next version from the last commit and publishes it
(docs/releases.md, "The dev channel").

.DESCRIPTION
The version is the last release's with one more in its last number, and
-dev.N, N being the commits since that release: 0.9.7-dev.12 is 12 commits
after 0.9.6. It is built from a checkout of its own, so uncommitted changes are
never in it, signed with the dev key, and put on GitHub in the one pre-release
called "dev", in place of the build before.

The dev key ($DevKey below) is this user's, so no administrator is needed. Only
servers on the Dev channel take what it signs.

.PARAMETER ReleaseKey
Sign with this PC's release key instead, as an administrator: only then can it
be read. For servers with a build from before the dev key, which don't know it.

.PARAMETER Built
Don't build again: sign and publish what an earlier run built from this commit.

.PARAMETER NoPublish
Build only: nothing is signed or goes to GitHub, and no administrator is needed.

.PARAMETER NoLinux
Without the .rpm and .deb: Linux servers then can't upgrade to it.

.PARAMETER Quick
Off unless given: builds only the part named, for a quick test, and publishes
nothing. Windows: the installer, without the Linux packages. Linux: the firmware
and the packages. Firmware: the boards' images.

.PARAMETER Distro
The WSL distribution that builds the Linux packages.

.EXAMPLE
packaging\publish-dev.ps1
#>
[CmdletBinding()]
param(
    [switch]$NoPublish,
    [switch]$ReleaseKey,
    [switch]$NoLinux,
    [switch]$Built,
    [ValidateSet('Windows', 'Linux', 'Firmware')][string]$Quick,
    [string]$Distro = 'FedoraLinux-45'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($Quick) {
    if ($Built) { throw '-Quick builds: not with -Built' }
    $NoPublish = $true   # a part of a build is never published
    if ($Quick -ne 'Linux') { $NoLinux = $true }
}

$Repo = Split-Path -Parent $PSScriptRoot
$GitHub = 'slevin22/Blueteeth'
$Cache = Join-Path $env:USERPROFILE '.cache\blueteeth'
$Tree = Join-Path $Cache 'dev-channel'
$DevKey = Join-Path $env:USERPROFILE '.config\blueteeth\dev-channel.key'

# Runs a program and stops here if it fails.
function Invoke-Checked([string]$Exe, [string[]]$Arguments) {
    # Native programs write progress to stderr: not errors.
    $ErrorActionPreference = 'Continue'
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Exe $($Arguments[0]) failed ($LASTEXITCODE)" }
}

if (-not $NoPublish -and -not $ReleaseKey -and -not (Test-Path $DevKey)) {
    throw "no dev key at $DevKey (docs/releases.md, or -ReleaseKey as an administrator)"
}
if (-not $NoPublish -and $ReleaseKey) {
    # Before a build of several minutes, not after it.
    $me = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'run this in a terminal opened as administrator: only then can the release key be read (or without -ReleaseKey, to sign with the dev key)'
    }
}

# --- Which version ----------------------------------------------------------------
$commit = Invoke-Checked git @('-C', $Repo, 'rev-parse', 'HEAD')
if (-not $NoPublish) {
    # What is published has its source on GitHub (GPL).
    Invoke-Checked git @('-C', $Repo, 'fetch', '--quiet', 'origin', 'main')
    & git -C $Repo merge-base --is-ancestor $commit origin/main
    if ($LASTEXITCODE -ne 0) { throw "commit $($commit.Substring(0, 7)) isn't on GitHub: push main first" }
    Invoke-Checked gh @('auth', 'status') | Out-Null
}
$last = Invoke-Checked git @('-C', $Repo, 'describe', '--tags', '--abbrev=0', '--match', 'v[0-9]*')
if ($last -notmatch '\Av(\d+)\.(\d+)\.(\d+)\z') { throw "the last release's tag, $last, isn't vN.N.N" }
$next = '{0}.{1}.{2}' -f $Matches[1], $Matches[2], ([int]$Matches[3] + 1)
$count = Invoke-Checked git @('-C', $Repo, 'rev-list', '--count', "$last..$commit")
if ($count -eq '0') { throw "nothing is new since $last" }
$Version = "$next-dev.$count"
$OutDir = Join-Path $Cache "dist\$Version"
Write-Host "Blueteeth $Version, from commit $($commit.Substring(0, 7))"
# Says what the files in $OutDir were built from, once they all are: the
# version alone doesn't, as an amended commit has the same.
$BuiltMark = Join-Path $OutDir 'built-from.txt'

# --- Build --------------------------------------------------------------------------
if ($Built) {
    $from = @(if (Test-Path $BuiltMark) { Get-Content $BuiltMark })
    if ($from -notcontains $commit) { throw "there's no complete build from commit $($commit.Substring(0, 7)): run this without -Built" }
    if (-not $NoLinux -and $from -notcontains 'linux') { throw 'the last build has no Linux packages: run this without -Built, or with -NoLinux' }
} elseif (Test-Path (Join-Path $Tree '.git')) {
    # Its own clone may not have a commit that isn't pushed yet (-NoPublish).
    Invoke-Checked git @('-C', $Tree, 'fetch', '--quiet', $Repo, 'HEAD')
    Invoke-Checked git @('-C', $Tree, 'checkout', '--quiet', '--force', '--detach', $commit)
} else {
    Invoke-Checked git @('-C', $Repo, 'worktree', 'add', '--force', '--detach', $Tree, $commit)
}
if (-not $Built) {
    if (Test-Path $BuiltMark) { Remove-Item -Force $BuiltMark }
    & (Join-Path $Tree 'packaging\set-version.ps1') -Version $Version
    # The Linux packages compile beside everything else, and take the firmware
    # when it's there (test-release.sh --wait-firmware).
    $firmware = Join-Path $OutDir 'firmware'
    foreach ($old in $firmware, "$firmware.failed") { if (Test-Path $old) { Remove-Item -Recurse -Force $old } }
    $linuxJob = $null
    if (-not $NoLinux) {
        New-Item -ItemType Directory -Force (Join-Path $OutDir 'linux') | Out-Null
        $inWsl = { param($path) '/mnt/' + $path.Substring(0, 1).ToLower() + $path.Substring(2).Replace('\', '/') }
        $script = "cd '$(& $inWsl $Tree)' && bash packaging/test-release.sh --no-test --wait-firmware --firmware '$(& $inWsl $firmware)' --out '$(& $inWsl (Join-Path $OutDir 'linux'))'"
        Write-Host 'building the Linux packages meanwhile (their output comes at the end)...'
        $linuxJob = Start-Job -ArgumentList $Distro, $script -ScriptBlock {
            param($Distro, $Script)
            $ErrorActionPreference = 'Continue'
            & wsl -d $Distro -u root -- bash -c $Script 2>&1 | ForEach-Object { "$_" }
            "exit $LASTEXITCODE"
        }
    }
    $build = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $Tree 'packaging\build-release.ps1'), '-OutDir', $OutDir, '-AllowMissingBoards')
    if ($Quick -in 'Linux', 'Firmware') { $build += '-FirmwareOnly' }
    $done = $false
    try {
        Invoke-Checked powershell $build
        $done = $true
    } finally {
        if (-not $done -and $linuxJob) {
            # Without this the packages would wait for firmware that may never come.
            New-Item -ItemType File -Force "$firmware.failed" | Out-Null
            Receive-Job $linuxJob -Wait -AutoRemoveJob | Write-Host
        }
    }
    if ($linuxJob) {
        $said = @(Receive-Job $linuxJob -Wait -AutoRemoveJob)
        $said | Write-Host
        if ($said[-1] -ne 'exit 0') { throw "the Linux packages didn't build ($(Join-Path $OutDir 'linux\logs'))" }
    }
    if (-not $Quick) { Set-Content -Encoding ascii $BuiltMark (@($commit) + @(if (-not $NoLinux) { 'linux' })) }
}
if ($Quick) {
    Write-Host "Built ($Quick only), not signed or published: $OutDir"
    exit 0
}
$setup = Join-Path $OutDir "Blueteeth-$Version-setup.exe"
$installers = @($setup)
if (-not $NoLinux) {
    $linux = Join-Path $OutDir 'linux'
    $packages = @(Get-ChildItem -Recurse -File $linux -Include "blueteeth-$Version-*.x86_64.rpm", "blueteeth_$Version-*_amd64.deb")
    if ($packages.Count -ne 2) { throw "expected a .rpm and a .deb of $Version in $linux, found $($packages.Count)" }
    $installers += $packages.FullName
}

foreach ($file in @($installers) + (Join-Path $OutDir 'release-manifest.json')) {
    if (-not (Test-Path $file)) { throw "$file isn't there: run this without -Built" }
}

if ($NoPublish) {
    Write-Host "Built, not signed or published: $OutDir"
    exit 0
}

# --- Sign -----------------------------------------------------------------------------
$manifest = Join-Path $OutDir 'release-manifest.json'
# @() around it all: a list of one would otherwise come out as text, and + would join it.
$sign = @(if ($ReleaseKey) { '--sign-release-manifest' } else { '--sign-dev-manifest'; $DevKey })
$said = Invoke-Checked (Join-Path $OutDir 'stage\blueteeth-service.exe') ($sign + $manifest + $installers)
$said | Write-Host
if ("$said" -match 'Not the key built into Blueteeth') {
    throw 'signed with another key than the one built into Blueteeth: no server would take it. With -ReleaseKey, run this in your own terminal, on the PC that holds the release key.'
}

# --- Publish --------------------------------------------------------------------------
# The installers first, then the manifest that names them, and only then are the
# old ones deleted: a server that looks meanwhile finds one build or the other.
$notes = Join-Path $OutDir 'notes.md'
$changes = Invoke-Checked git @('-C', $Repo, 'log', '--no-merges', '--format=- %s', "$last..$commit")
$text = @("The newest test build, **$Version**, for servers on the Dev (nightly) channel (Settings, Updates). It may not work as it should.", '',
    "Since $($last):", '') + $changes
[IO.File]::WriteAllLines($notes, $text)
$title = "Dev build $Version"
$ErrorActionPreference = 'Continue'   # gh says on stderr that it isn't there yet
& gh release view dev --repo $GitHub 2>&1 | Out-Null
$there = $LASTEXITCODE -eq 0
$ErrorActionPreference = 'Stop'
if (-not $there) {
    Invoke-Checked gh @('release', 'create', 'dev', '--repo', $GitHub, '--prerelease', '--target', $commit, '--title', $title, '--notes-file', $notes)
}
Invoke-Checked gh (@('release', 'upload', 'dev', '--repo', $GitHub, '--clobber') + $installers)
Invoke-Checked gh @('release', 'upload', 'dev', '--repo', $GitHub, '--clobber', $manifest)
Invoke-Checked gh @('api', '--silent', '-X', 'PATCH', "repos/$GitHub/git/refs/tags/dev", '-f', "sha=$commit", '-F', 'force=true')
Invoke-Checked gh @('release', 'edit', 'dev', '--repo', $GitHub, '--prerelease', '--title', $title, '--notes-file', $notes)
$keep = @($installers | ForEach-Object { Split-Path -Leaf $_ }) + 'release-manifest.json'
$assets = Invoke-Checked gh @('release', 'view', 'dev', '--repo', $GitHub, '--json', 'assets', '--jq', '.assets[].name')
foreach ($name in $assets) {
    if ($keep -notcontains $name) { Invoke-Checked gh @('release', 'delete-asset', 'dev', $name, '--repo', $GitHub, '--yes') }
}
Write-Host "Published: https://github.com/$GitHub/releases/tag/dev"
exit 0
