<#
.SYNOPSIS
Builds a Blueteeth release on Windows (docs/packaging.md): the service and tray
in release mode, the firmware for every board, the installer, checksums and
an unsigned release manifest draft. Release work only: nothing day to day
calls this.

.PARAMETER OutDir
Where everything goes. Default: %USERPROFILE%\.cache\blueteeth\dist\<version>
(outside the synced folder).

.PARAMETER AllowMissingBoards
Finish with success even if Pico 2 W, Pico W or ESP32 firmware didn't build
(they are still reported). The Pimoroni board must always build.

.PARAMETER IdfPath
ESP-IDF v5.5, for the ESP32 boards (docs/esp32.md). Default: $env:IDF_PATH,
else %USERPROFILE%\esp\esp-idf.

.PARAMETER SkipFirmware
Don't build firmware (the installer then has none, unless -FirmwareFrom).

.PARAMETER FirmwareFrom
A folder of firmware images built before (an earlier output's firmware\), used
as they are instead of building them.

.PARAMETER SkipSoftwareNode
Don't build the software node (blueteeth-pc, a PC's own Bluetooth adapter as a
node) or fetch Realtek's firmware for it; the installer then has none.

.PARAMETER SkipInstaller
Don't build the installer.

.EXAMPLE
packaging\build-release.ps1 -OutDir C:\temp\dist
#>
[CmdletBinding()]
param(
    [string]$OutDir,
    [switch]$AllowMissingBoards,
    [string]$IdfPath,
    [switch]$SkipFirmware,
    [string]$FirmwareFrom,
    [switch]$SkipSoftwareNode,
    [switch]$SkipInstaller
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Repo = Split-Path -Parent $PSScriptRoot
$Boards = @('pimoroni', 'pico2_w', 'pico_w')   # firmware/CMakePresets.json
$EspBoards = @('atom_u')                       # firmware/esp32/main/boards.h
$Results = [ordered]@{}

function Get-CrateVersion([string]$Manifest) {
    $line = Select-String -Path $Manifest -Pattern '^version = "(.+)"$' | Select-Object -First 1
    if (-not $line) { throw "no version in $Manifest" }
    $line.Matches[0].Groups[1].Value
}

function Get-FirmwareVersion {
    $text = Get-Content -Raw (Join-Path $Repo 'firmware\CMakeLists.txt')
    $parts = foreach ($name in 'MAJOR', 'MINOR', 'PATCH') {
        if ($text -notmatch "set\(BLUETEETH_VERSION_$name (\d+)\)") { throw "no BLUETEETH_VERSION_$name in firmware\CMakeLists.txt" }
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

$Steps = @{}

# Starts programs (@{ Exe; Args }, one after the other) beside whatever else is
# running, their output to a log file. Wait-Step says whether all succeeded.
function Start-Step([string]$Name, [string]$Log, [string]$Dir, [object[]]$Commands) {
    Write-Host "building $Name..."
    $job = Start-Job -ArgumentList $Log, $Dir, (ConvertTo-Json -Depth 4 -InputObject $Commands) -ScriptBlock {
        param($Log, $Dir, $Json)
        # Native programs write progress to stderr: keep it as text, not errors.
        $ErrorActionPreference = 'Continue'
        Set-Location $Dir
        $commands = ConvertFrom-Json $Json
        foreach ($command in $commands) {
            $exe = $command.Exe
            $arguments = [string[]]$command.Args
            try {
                & $exe @arguments 2>&1 | ForEach-Object { "$_" } | Add-Content -Encoding utf8 $Log
            } catch {
                $_ | Out-String | Add-Content -Encoding utf8 $Log
                return $false
            }
            if ($LASTEXITCODE -ne 0) { return $false }
        }
        return $true
    }
    $Steps[$Name] = @{ Job = $job; From = Get-Date }
}

function Wait-Step([string]$Name) {
    $step = $Steps[$Name]
    $said = @(Receive-Job -Job $step.Job -Wait)
    $took = [int]($step.Job.PSEndTime - $step.From).TotalSeconds
    Remove-Job $step.Job
    $Steps.Remove($Name)
    $ok = $said.Count -gt 0 -and $said[-1] -eq $true
    Write-Host "  $Name $(if ($ok) { 'done' } else { 'FAILED' }) ($took s)"
    return $ok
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

# The [usbip-win2] values of packaging\windows\usbip-win2.lock.
function Read-UsbipLock {
    $lock = @{}
    foreach ($line in Get-Content (Join-Path $Repo 'packaging\windows\usbip-win2.lock')) {
        if ($line -match '^\s*([a-z0-9_]+)\s*=\s*(.+?)\s*$') { $lock[$Matches[1]] = $Matches[2] }
    }
    foreach ($key in 'version', 'tag', 'url', 'sha256', 'signer_thumbprint', 'signer', 'source', 'licence') {
        if (-not $lock[$key]) { throw "usbip-win2.lock has no $key" }
    }
    $lock
}

# Why $Path isn't the pinned usbip-win2 setup, or $null when it is: the
# SHA-256 and a valid Authenticode signature by the pinned certificate.
function Test-UsbipSetup([string]$Path, $Lock) {
    $hash = (Get-FileHash -Algorithm SHA256 $Path).Hash.ToLower()
    if ($hash -ne $Lock.sha256.ToLower()) { return "SHA-256 is $hash, not $($Lock.sha256)" }
    $signature = Get-AuthenticodeSignature $Path
    if ($signature.Status -ne 'Valid') { return "signature is $($signature.Status): $($signature.StatusMessage)" }
    if ($signature.SignerCertificate.Thumbprint -ne $Lock.signer_thumbprint) {
        return "signed by $($signature.SignerCertificate.Subject) ($($signature.SignerCertificate.Thumbprint)), not the pinned certificate $($Lock.signer_thumbprint)"
    }
    return $null
}

# The pinned usbip-win2 setup, downloaded once into its own folder outside
# the synced one and checked every time. Throws if it doesn't match.
function Get-UsbipSetup($Lock) {
    $dir = Join-Path $env:USERPROFILE ".cache\blueteeth\downloads\usbip-win2-$($Lock.version)"
    $file = Join-Path $dir ([System.IO.Path]::GetFileName(([uri]$Lock.url).AbsolutePath))
    if (-not (Test-Path $file)) {
        New-Item -ItemType Directory -Force $dir | Out-Null
        $partial = "$file.partial"
        Write-Host "downloading usbip-win2 $($Lock.version)..."
        Invoke-WebRequest -UseBasicParsing $Lock.url -OutFile $partial
        $why = Test-UsbipSetup $partial $Lock
        if ($why) {
            Remove-Item -Force $partial
            throw "the downloaded usbip-win2 setup isn't the pinned one: $why"
        }
        Move-Item $partial $file
    }
    $why = Test-UsbipSetup $file $Lock
    if ($why) { throw "$file isn't the pinned usbip-win2 setup: $why (delete it to download it again)" }
    $file
}

# Realtek's firmware for the software node, as pinned in realtek-firmware.lock.
function Read-RealtekLock {
    $lock = @{}
    foreach ($line in Get-Content (Join-Path $Repo 'packaging\windows\realtek-firmware.lock')) {
        if ($line -match '^\s*([a-z0-9_]+)\s*=\s*(.+?)\s*$') { $lock[$Matches[1]] = $Matches[2] }
    }
    foreach ($key in 'commit', 'base', 'version', 'source', 'fw', 'fw_sha256', 'config', 'config_sha256', 'licence', 'licence_sha256') {
        if (-not $lock[$key]) { throw "realtek-firmware.lock has no $key" }
    }
    $lock
}

# Each pinned file, downloaded once into the cache and checked every time:
# returns the local paths of the firmware, config and licence files.
function Get-RealtekFiles($Lock) {
    $dir = Join-Path $env:USERPROFILE ".cache\blueteeth\downloads\realtek-$($Lock.commit.Substring(0, 12))"
    New-Item -ItemType Directory -Force $dir | Out-Null
    $paths = @()
    foreach ($key in 'fw', 'config', 'licence') {
        $file = Join-Path $dir ([System.IO.Path]::GetFileName($Lock[$key]))
        if (-not (Test-Path $file)) {
            Write-Host "downloading $($Lock[$key]) from linux-firmware..."
            Invoke-WebRequest -UseBasicParsing "$($Lock.base)/$($Lock.commit)/$($Lock[$key])" -OutFile "$file.partial"
            Move-Item -Force "$file.partial" $file
        }
        $hash = (Get-FileHash -Algorithm SHA256 $file).Hash.ToLowerInvariant()
        if ($hash -ne $Lock["$($key)_sha256"]) { throw "$file isn't the pinned $($Lock[$key]) (SHA-256 $hash; delete it to download it again)" }
        $paths += $file
    }
    $paths
}

# --- Versions -------------------------------------------------------------------
$Version = Get-CrateVersion (Join-Path $Repo 'service\Cargo.toml')
$TrayVersion = Get-CrateVersion (Join-Path $Repo 'tray\Cargo.toml')
if ($Version -ne $TrayVersion) {
    throw "service is $Version but tray is $($TrayVersion): give them the same version (docs/packaging.md)"
}
$FirmwareVersion = Get-FirmwareVersion
if (-not $OutDir) { $OutDir = Join-Path $env:USERPROFILE ".cache\blueteeth\dist\$Version" }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$Logs = Join-Path $OutDir 'logs'
$Stage = Join-Path $OutDir 'stage'
$FirmwareOut = Join-Path $OutDir 'firmware'
foreach ($dir in $Logs, $Stage) {
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    New-Item -ItemType Directory -Force $dir | Out-Null
}
Write-Host "Blueteeth $Version (firmware $FirmwareVersion) -> $OutDir"

# --- Service and tray -------------------------------------------------------------
$Target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $env:USERPROFILE '.cache\blueteeth\target-release' }
$env:CARGO_TARGET_DIR = $Target
# The programs name their source files in error messages: leave out this PC's
# folders (docs/CODING_STANDARDS.md 1.3). Cargo's own flag separator, as the
# folders may have spaces.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$env:USERPROFILE=~", "--remap-path-prefix=$Repo=blueteeth",
    "--remap-path-prefix=$cargoHome=cargo") -join [char]0x1f
# The same for C code in crates (MSVC's own switch).
$env:CFLAGS = "/d1trimfile:$env:USERPROFILE\ $env:CFLAGS".Trim()
# All at the same time, each in a folder of its own (Cargo lets only one build
# at a time into one).
$Crates = @(@{ Dir = 'service'; Bin = 'blueteeth-service' }, @{ Dir = 'tray'; Bin = 'blueteeth-tray' })
foreach ($crate in $Crates) {
    Start-Step $crate.Bin (Join-Path $Logs "$($crate.Bin).log") (Join-Path $Repo $crate.Dir) @(
        @{ Exe = 'cargo'; Args = @('build', '--release', '--locked', '--target-dir', (Join-Path $Target $crate.Dir), '--bin', $crate.Bin) })
}
# The software node (below) too. Built only from committed source.
$softwareTracked = (& git -C $Repo ls-files -- 'firmware/pc/CMakeLists.txt') -ne $null
$BuildSoftwareNode = $softwareTracked -and -not $SkipSoftwareNode
if ($BuildSoftwareNode) {
    $sdk = if ($env:PICO_SDK_PATH) { $env:PICO_SDK_PATH } else { Join-Path $env:USERPROFILE '.pico-sdk\sdk\2.2.0' }
    $btstack = Join-Path $sdk 'lib\btstack'
    if (-not (Test-Path (Join-Path $btstack 'LICENSE'))) { throw "BTstack not found at $btstack (set PICO_SDK_PATH)" }
    $nodeBuild = Join-Path $OutDir 'software-node-build'
    # The C runtime built in (/MT): the installer carries no runtime of its own.
    Start-Step 'blueteeth-pc' (Join-Path $Logs 'software-node.log') $Repo @(
        @{ Exe = 'cmake'; Args = @('-S', 'firmware\pc', '-B', $nodeBuild, '-G', 'Visual Studio 17 2022', '-A', 'x64',
                "-DBTSTACK_ROOT=$btstack", '-DBLUETEETH_PC_TUNNEL=ON', '-DCMAKE_POLICY_DEFAULT_CMP0091=NEW',
                '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded') },
        @{ Exe = 'cmake'; Args = @('--build', $nodeBuild, '--config', 'Release', '--parallel', '--target', 'blueteeth-pc') })
    # blueteeth-winusb: gives the adapter WinUSB with a driver package signed on
    # the owner's PC (libwdi, LGPL-3.0, fetched at a pinned commit).
    $winusbBuild = Join-Path $OutDir 'winusb-build'
    Start-Step 'blueteeth-winusb' (Join-Path $Logs 'winusb.log') $Repo @(
        @{ Exe = 'cmake'; Args = @('-S', 'firmware\pc\winusb', '-B', $winusbBuild, '-G', 'Visual Studio 17 2022', '-A', 'x64') },
        @{ Exe = 'cmake'; Args = @('--build', $winusbBuild, '--config', 'Release', '--parallel', '--target', 'blueteeth-winusb') })
}
foreach ($crate in $Crates) {
    $ok = Wait-Step $crate.Bin
    $Results[$crate.Bin] = if ($ok) { 'ok' } else { "FAILED (logs\$($crate.Bin).log)" }
    if (-not $ok) { throw "$($crate.Bin) didn't build; see $Logs\$($crate.Bin).log" }
    $exe = Join-Path $Target "$($crate.Dir)\release\$($crate.Bin).exe"
    $text = [System.Text.Encoding]::GetEncoding(28591).GetString([System.IO.File]::ReadAllBytes($exe))
    if ($text -match [regex]::Escape($env:USERPROFILE)) { throw "$($crate.Bin) contains this PC's folder names" }
    Copy-Item $exe $Stage
}
Copy-Item (Join-Path $Repo 'LICENSE') (Join-Path $Stage 'LICENSE.txt')
Copy-Item (Join-Path $Repo 'LICENSE-EXCEPTION.txt') $Stage
$python = (Get-Command python3 -ErrorAction SilentlyContinue), (Get-Command python -ErrorAction SilentlyContinue) | Where-Object { $_ } | Select-Object -First 1
if (-not $python) { throw 'Python 3 is needed for the third-party licence list' }
$ok = Invoke-Logged (Join-Path $Logs 'licences.log') $Repo $python.Source @(
    'packaging\third-party-licenses.py', '--target', 'x86_64-pc-windows-msvc',
    '--out', (Join-Path $Stage 'THIRD-PARTY-LICENSES.txt'), 'service\Cargo.toml', 'tray\Cargo.toml')
$Results['licences'] = if ($ok) { 'ok' } else { 'FAILED (logs\licences.log)' }
if (-not $ok) { throw "the licence list failed; see $Logs\licences.log" }

# --- Firmware, every board --------------------------------------------------------
$MissingBoards = @()
if ($FirmwareFrom) {
    if (-not (Test-Path (Join-Path $FirmwareFrom 'pimoroni\blueteeth_m4.uf2'))) { throw "no firmware images in $FirmwareFrom" }
    $from = (Resolve-Path $FirmwareFrom).Path
    if ($from -ne $FirmwareOut) {
        if (Test-Path $FirmwareOut) { Remove-Item -Recurse -Force $FirmwareOut }
        Copy-Item -Recurse $from $FirmwareOut
    }
    Copy-Item -Recurse $FirmwareOut (Join-Path $Stage 'firmware')
    $Results['firmware'] = "ok: as built before, from $from"
} elseif ($SkipFirmware) {
    $Results['firmware'] = 'skipped'
} else {
    if (Test-Path $FirmwareOut) { Remove-Item -Recurse -Force $FirmwareOut }
    foreach ($board in $Boards) {
        Write-Host "building firmware: $board..."
        $log = Join-Path $Logs "firmware-$board.log"
        $firmwareDir = Join-Path $Repo 'firmware'
        $ok = (Invoke-Logged $log $firmwareDir 'cmake' @('--preset', $board)) -and
              (Invoke-Logged $log $firmwareDir 'cmake' @('--build', '--preset', $board))
        $build = Join-Path $env:USERPROFILE ".cache\blueteeth\firmware\$board"
        $uf2 = Join-Path $build 'blueteeth_m4.uf2'
        if ($ok -and (Test-Path $uf2)) {
            $dest = Join-Path $FirmwareOut $board
            New-Item -ItemType Directory -Force $dest | Out-Null
            Copy-Item $uf2 $dest
            # The partition table is for RP2350 boards only; an RP2040 build
            # folder may still hold one from an older configuration.
            $table = Join-Path $build 'blueteeth_pt.uf2'
            $cache = Join-Path $build 'CMakeCache.txt'
            $rp2350 = (Test-Path $cache) -and (Select-String -Path $cache -Pattern '^PICO_PLATFORM:\w+=rp2350' -Quiet)
            if ($rp2350 -and (Test-Path $table)) { Copy-Item $table $dest }
            $Results["firmware $board"] = 'ok'
        } else {
            $why = if ($ok) { 'built, but no blueteeth_m4.uf2' } else { 'did not build' }
            $Results["firmware $board"] = "FAILED: $why (logs\firmware-$board.log)"
            $MissingBoards += $board
        }
    }
    # ESP32 boards: an ESP-IDF build each; the app image plus what the
    # Firmware page flashes a new board with (flasher_args.json and the
    # files it names: bootloader, partition table, update data).
    if (-not $IdfPath) { $IdfPath = if ($env:IDF_PATH) { $env:IDF_PATH } else { Join-Path $env:USERPROFILE 'esp\esp-idf' } }
    $export = Join-Path $IdfPath 'export.ps1'
    foreach ($board in $EspBoards) {
        $folder = "esp32_$board"
        Write-Host "building firmware: $folder..."
        $log = Join-Path $Logs "firmware-$folder.log"
        $build = Join-Path $env:USERPROFILE ".cache\blueteeth\firmware\$folder"
        $ok = $false
        $why = 'did not build'
        if (-not (Test-Path $export)) {
            $why = "ESP-IDF not found at $IdfPath (pass -IdfPath)"
        } else {
            # In its own PowerShell, so ESP-IDF's environment stays there.
            $command = ". '$export' *> `$null; idf.py -B '$build' -DBLUETEETH_ESP32_BOARD=$board build"
            $ok = Invoke-Logged $log (Join-Path $Repo 'firmware\esp32') 'powershell' @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', $command)
        }
        $flasherArgs = Join-Path $build 'flasher_args.json'
        if ($ok -and (Test-Path $flasherArgs)) {
            $dest = Join-Path $FirmwareOut $folder
            New-Item -ItemType Directory -Force $dest | Out-Null
            Copy-Item $flasherArgs $dest
            $files = (Get-Content -Raw $flasherArgs | ConvertFrom-Json).flash_files.PSObject.Properties.Value
            foreach ($file in $files) {
                $target = Join-Path $dest $file
                New-Item -ItemType Directory -Force (Split-Path -Parent $target) | Out-Null
                Copy-Item (Join-Path $build $file) $target
            }
            $Results["firmware $folder"] = 'ok'
        } else {
            if ($ok) { $why = 'built, but no flasher_args.json' }
            $Results["firmware $folder"] = "FAILED: $why (logs\firmware-$folder.log)"
            $MissingBoards += $folder
        }
    }
    # The licences of the libraries built into the firmware go with it.
    $sdk = if ($env:PICO_SDK_PATH) { $env:PICO_SDK_PATH } else { Join-Path $env:USERPROFILE '.pico-sdk\sdk\2.2.0' }
    $notices = [ordered]@{
        'BTstack'                                     = "$sdk\lib\btstack\LICENSE"
        'BTstack, on Raspberry Pi hardware'           = "$sdk\src\rp2_common\pico_btstack\LICENSE.RP"
        'Raspberry Pi Pico SDK'                       = "$sdk\LICENSE.TXT"
        'cyw43-driver (Pico)'                         = "$sdk\lib\cyw43-driver\LICENSE"
        'cyw43-driver, on Raspberry Pi hardware'      = "$sdk\lib\cyw43-driver\LICENSE.RP"
        'TinyUSB (Pico)'                              = "$sdk\lib\tinyusb\LICENSE"
        'lwIP'                                        = "$sdk\lib\lwip\COPYING"
        'Mbed TLS'                                    = "$sdk\lib\mbedtls\LICENSE"
        'ESP-IDF (ESP32)'                             = "$IdfPath\LICENSE"
    }
    if (Test-Path $FirmwareOut) {
        $text = @('Blueteeth node firmware: licences of the libraries built into it.', 'Blueteeth itself: GPL-3.0-only with an additional permission (LICENSE, LICENSE-EXCEPTION.txt).')
        foreach ($name in $notices.Keys) {
            if (-not (Test-Path $notices[$name])) { throw "no licence file for $($name): $($notices[$name])" }
            $text += '', ('=' * 78), $name, ('=' * 78), '', [System.IO.File]::ReadAllText($notices[$name])
        }
        $text -join "`r`n" | Set-Content -Encoding utf8 (Join-Path $FirmwareOut 'THIRD-PARTY-LICENSES.txt')
        Copy-Item -Recurse $FirmwareOut (Join-Path $Stage 'firmware')
    }
}

# --- Software node (a PC's own adapter) --------------------------------------------
# blueteeth-pc, the tunnel variant, with BTstack from the Pico SDK; Realtek's
# firmware files beside it, unmodified; their licences in its folder.
$SoftwareNotice = $null
if ($SkipSoftwareNode) {
    $Results['software node'] = 'skipped'
} elseif (-not $softwareTracked) {
    $Results['software node'] = 'skipped: firmware/pc is not committed yet'
} else {
    $ok = Wait-Step 'blueteeth-pc'
    $exe = Join-Path $nodeBuild 'Release\blueteeth-pc.exe'
    if (-not $ok -or -not (Test-Path $exe)) { throw "the software node didn't build; see $Logs\software-node.log" }
    $text = [System.Text.Encoding]::GetEncoding(28591).GetString([System.IO.File]::ReadAllBytes($exe))
    if ($text -match [regex]::Escape($env:USERPROFILE)) { throw "blueteeth-pc contains this PC's folder names" }
    $dest = Join-Path $Stage 'software-node'
    New-Item -ItemType Directory -Force $dest | Out-Null
    Copy-Item $exe $dest
    $ok = Wait-Step 'blueteeth-winusb'
    $winusb = Join-Path $winusbBuild 'Release\blueteeth-winusb.exe'
    if (-not $ok -or -not (Test-Path $winusb)) { throw "blueteeth-winusb didn't build; see $Logs\winusb.log" }
    $text = [System.Text.Encoding]::GetEncoding(28591).GetString([System.IO.File]::ReadAllBytes($winusb))
    if ($text -match [regex]::Escape($env:USERPROFILE)) { throw "blueteeth-winusb contains this PC's folder names" }
    Copy-Item $winusb, (Join-Path $winusbBuild 'Release\blueteeth-winusb.inf') $dest
    $libwdi = Join-Path $winusbBuild '_deps\libwdi-src'
    $lock = Read-RealtekLock
    $fw, $config, $licence = Get-RealtekFiles $lock
    # Under the names BTstack builds the paths with (linux-firmware's without
    # ".bin"): it finds the adapter's entry in its table only that way, and
    # the node looks for exactly these (firmware/pc/pc_main.c). Shipped with
    # ".bin" in 0.4.0, the installed node couldn't start (exit 5).
    $shippedFw = Join-Path $dest 'rtl8761bu_fw'
    $shippedConfig = Join-Path $dest 'rtl8761bu_config'
    Copy-Item $fw $shippedFw
    Copy-Item $config $shippedConfig
    $nodeText = [System.Text.Encoding]::GetEncoding(28591).GetString([System.IO.File]::ReadAllBytes($exe))
    foreach ($name in 'rtl8761bu_fw', 'rtl8761bu_config') {
        if ($nodeText -notmatch [regex]::Escape($name)) { throw "blueteeth-pc doesn't look for $name; the staged firmware names don't match it" }
    }
    $SoftwareNotice = @(
        'The software node (software-node\blueteeth-pc.exe) runs a PC''s own Bluetooth adapter as a',
        'Blueteeth node. It is built with BTstack, by BlueKitchen GmbH, which is licensed for',
        'personal, non-commercial use only (clause 4 below): so is the software node. Blueteeth''s',
        'other parts are not limited this way.',
        '',
        'blueteeth-winusb.exe, which gives the adapter Windows'' WinUSB driver, is built with libwdi',
        '1.5.1 by Pete Batard (https://github.com/pbatard/libwdi, commit 9b23b82a), under the GNU',
        'Lesser General Public License 3.0, reproduced below. Its source and Blueteeth''s are',
        'available from Blueteeth; you may change libwdi and build the program again with it',
        '(firmware/pc/winusb).',
        '',
        "Realtek's firmware for the adapter (rtl8761bu_fw and rtl8761bu_config: linux-firmware's",
        "$([System.IO.Path]::GetFileName($fw)) and $([System.IO.Path]::GetFileName($config)), named as BTstack looks for them,",
        "version $($lock.version)) is included unmodified from linux-firmware: $($lock.source)",
        'It is under Realtek''s licence, reproduced below: redistribution in binary form only, without',
        'modification; no reverse engineering.',
        '',
        ('=' * 78), 'BTstack', ('=' * 78), '',
        [System.IO.File]::ReadAllText((Join-Path $btstack 'LICENSE')),
        '', ('=' * 78), 'Realtek Bluetooth firmware', ('=' * 78), '',
        [System.IO.File]::ReadAllText($licence),
        '', ('=' * 78), 'libwdi (GNU Lesser General Public License 3.0)', ('=' * 78), '',
        [System.IO.File]::ReadAllText((Join-Path $libwdi 'COPYING-LGPL'))
    ) -join "`r`n"
    Set-Content -Encoding utf8 (Join-Path $dest 'THIRD-PARTY-LICENSES.txt') $SoftwareNotice
    $Results['software node'] = "ok: Realtek firmware $($lock.version), SHA-256 match"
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
        # usbip-win2, pinned and checked (refuses to build otherwise).
        $lock = Read-UsbipLock
        $usbip = Get-UsbipSetup $lock
        $Results['usbip-win2'] = "ok: $($lock.version), SHA-256 and signature ($($lock.signer)) match"
        $notice = @(
            "usbip-win2 $($lock.version) is bundled with Blueteeth's Windows installer, unchanged:",
            "the signed installer $($lock.url)",
            "(SHA-256 $($lock.sha256)).",
            '',
            "Source code of this exact version: $($lock.source)",
            "Licence: $($lock.licence), reproduced below. Blueteeth itself is under the GNU GPL, version 3.",
            '',
            (Get-Content -Raw (Join-Path $Repo 'packaging\windows\usbip-win2-LICENSE.txt'))
        ) -join "`r`n"
        New-Item -ItemType Directory -Force (Join-Path $Stage 'usbip-win2') | Out-Null
        Set-Content -Encoding utf8 (Join-Path $Stage 'usbip-win2\NOTICE.txt') $notice
        $shown = (Get-Content -Raw (Join-Path $Stage 'LICENSE-EXCEPTION.txt')) + "`r`n`r`n" + ('-' * 72) + "`r`n`r`n" + (Get-Content -Raw (Join-Path $Stage 'LICENSE.txt')) + "`r`n`r`n" + ('-' * 72) + "`r`n`r`n" + $notice
        if ($SoftwareNotice) { $shown += "`r`n`r`n" + ('-' * 72) + "`r`n`r`n" + $SoftwareNotice }
        Set-Content -Encoding utf8 (Join-Path $Stage 'LICENSE-installer.txt') $shown

        Write-Host 'building the installer...'
        $ok = Invoke-Logged (Join-Path $Logs 'installer.log') $Repo $iscc @(
            '/Q', "/DAppVersion=$Version", "/DStageDir=$Stage", "/DOutputDir=$OutDir",
            "/DUsbipSetup=$usbip", "/DUsbipVersion=$($lock.version)", "/DUsbipSha256=$($lock.sha256)",
            (Join-Path $Repo 'packaging\windows\blueteeth.iss'))
        $Setup = Join-Path $OutDir "Blueteeth-$Version-setup.exe"
        $Results['installer'] = if ($ok -and (Test-Path $Setup)) { "ok: $Setup" } else { 'FAILED (logs\installer.log)' }
        if (-not ($ok -and (Test-Path $Setup))) { $Setup = $null }
    }
}

# --- Checksums and the manifest draft -------------------------------------------------
$sums = Get-ChildItem -Recurse -File $Stage, $OutDir -Include *.exe, *.uf2, *.bin |
    Where-Object { $_.FullName -notlike "$Logs*" } |
    Sort-Object FullName -Unique |
    ForEach-Object { '{0}  {1}' -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower(), $_.FullName.Substring($OutDir.Length + 1).Replace('\', '/') }
Set-Content -Encoding ascii (Join-Path $OutDir 'SHA256SUMS.txt') $sums
$manifest = [ordered]@{
    version          = $Version
    notes_url        = ''
    service_sha256   = (Get-FileHash -Algorithm SHA256 (Join-Path $Stage 'blueteeth-service.exe')).Hash.ToLower()
    firmware_version = $FirmwareVersion
}
# The installers get a signature of their own, so that servers can upgrade
# themselves (docs/releases.md). The Linux packages are added when signing.
if ($Setup) {
    $manifest.installers = [ordered]@{
        windows_x64 = [ordered]@{
            file   = Split-Path -Leaf $Setup
            size   = (Get-Item $Setup).Length
            sha256 = (Get-FileHash -Algorithm SHA256 $Setup).Hash.ToLower()
        }
    }
}
$manifest | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 (Join-Path $OutDir 'release-manifest.json')

# --- Microsoft Defender -----------------------------------------------------------------
# It takes unsigned programs it doesn't know for malware now and then, and
# removes them from the PCs they are installed on: better found here. It only
# looks: nothing is removed or changed.
$mpcmd = @(Get-ChildItem "$env:ProgramData\Microsoft\Windows Defender\Platform\*\MpCmdRun.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName) +
    @("$env:ProgramFiles\Windows Defender\MpCmdRun.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if ($mpcmd) {
    Write-Host 'scanning with Microsoft Defender...'
    $flagged = @()
    $unscanned = @()
    foreach ($file in @((Join-Path $Stage 'blueteeth-service.exe'), (Join-Path $Stage 'blueteeth-tray.exe'), $Setup) | Where-Object { $_ }) {
        $said = (& $mpcmd -Scan -ScanType 3 -File $file -DisableRemediation) -join ' '
        if ($said -match 'found no threats') { continue }
        if ($said -match 'found \d+ threats') { $flagged += Split-Path -Leaf $file } else { $unscanned += Split-Path -Leaf $file }
    }
    $Results['Defender'] = if ($flagged) { "FAILED: it takes $($flagged -join ', ') for malware (docs/packaging.md)" }
        elseif ($unscanned) { "not scanned: $($unscanned -join ', ')" } else { 'ok: no threats found' }
} else {
    $Results['Defender'] = 'not here, not scanned'
}

# --- Did upgrading itself change? --------------------------------------------------------
# A release whose upgrading is broken can't be mended by upgrading, and part of
# it runs as root: then, and only then, the Linux run needs its upgrade test.
$UpgradeTest = ''
$since = & git -C $Repo describe --tags --abbrev=0
if ($since) {
    & git -C $Repo diff --quiet $since -- service/src/upgrade service/src/updates.rs service/src/signing.rs `
        packaging/linux/blueteeth-upgrade.service packaging/linux/50-blueteeth-upgrade.rules `
        packaging/linux/blueteeth.service packaging/linux/blueteeth.spec packaging/linux/maintainer
}
if (-not $since -or $LASTEXITCODE -ne 0) {
    $UpgradeTest = ' --upgrade-test'
    $Results['upgrading'] = "changed since $since`: run the Linux build with --upgrade-test"
} else {
    $Results['upgrading'] = "unchanged since $since`: no upgrade test needed"
}

# --- Summary ----------------------------------------------------------------------------
Write-Host ''
Write-Host "Blueteeth $Version, firmware $FirmwareVersion"
foreach ($key in $Results.Keys) { Write-Host ('  {0,-18} {1}' -f $key, $Results[$key]) }
Write-Host "  output             $OutDir"
Write-Host "  next               Linux packages: packaging/test-release.sh$UpgradeTest --firmware <output>/firmware (in WSL);"
Write-Host '                     fill in notes_url in release-manifest.json, then sign it with THIS build''s program,'
Write-Host '                     naming every installer (docs/releases.md):'
Write-Host "                     & '$(Join-Path $Stage 'blueteeth-service.exe')' --sign-release-manifest '$(Join-Path $OutDir 'release-manifest.json')' '$(if ($Setup) { $Setup } else { '<setup.exe>' })' <.rpm> <.deb>"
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
