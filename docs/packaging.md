# Packaging and releases

How Blueteeth is packaged for Windows, Fedora and Debian/Ubuntu, and how a release is built and
tested. Files: `packaging/`. Decided 2026-12-16 (owner approved new tools for this).

**Release work only.** Day to day the project builds the Pimoroni board and Windows. The other
boards (Pico 2 W, Pico W), the Linux builds and the container tests run **only at a release**,
from `packaging/build-release.ps1` and `packaging/test-release.sh`. Nothing that runs day to day
(default scripts, tests, CMake presets, hooks) builds another board or Linux.

## Versions

- **Blueteeth's version** is the `version` in `service/Cargo.toml`; `tray/Cargo.toml` must say the
  same (both release scripts refuse to build otherwise). The installer, the packages, the release
  manifest and the update check all take it from there. For a release, run
  `packaging/set-version.ps1 -Version X.Y.Z`: it covers the service, platform and tray
  `Cargo.toml` files and both lock files. Dev builds are `X.Y.Z-dev.N` ([releases.md](releases.md), "The dev channel").
- **The firmware** keeps its own version (`BLUETEETH_VERSION_*` in `firmware/CMakeLists.txt`): nodes
  and the service compare firmware versions, not app versions. A release bundles whatever
  firmware version the tree builds, and says so (manifest `firmware_version`).

## Windows: Inno Setup, for the whole PC

`packaging/windows/blueteeth.iss` → `Blueteeth-<version>-setup.exe`.

- **Inno Setup 6, not MSI/WiX.** WiX v4+ needs the .NET SDK (an admin install here) and MSIs are
  awkward to build and test; Inno Setup installs per user without admin (`winget --scope user`),
  builds one `.exe`, has a scripting step to detect and install usbip-win2, and its licence allows
  any use. (Blueteeth's own install is now per machine; see below.)
- **For the whole PC, with administrator approval once** (`PrivilegesRequired=admin`, into
  `{autopf}\Blueteeth`, so Program Files). The service is a Windows service named "Blueteeth"
  (`service/core/src/winservice.rs`), started at boot as LocalSystem, so nodes and devices work before
  anyone signs in. Before installing, the installer stops the service (`net stop Blueteeth`) and
  the tray. **It runs and takes nothing from a user's own folders**, which any program of theirs can
  change. An install for one user (0.2.0 and before, never public) is left alone; the installer says
  to remove it by hand.
- **The data folder is never handed over.** Anybody may make a folder in `%ProgramData%`, so one
  that is there before Blueteeth is could hold anything. As soon as the new service program is in
  place, the installer runs `blueteeth-service.exe --prepare-install <role>`: a
  `%ProgramData%\Blueteeth` that isn't owned by SYSTEM or Administrators is moved aside whole
  (`Blueteeth.untrusted-<random>`) and a new one made, and the installer says so at the end. Every
  install since 0.3.0 has the right owner, so upgrades keep their data. The service checks the same
  at each start, for this folder and `Blueteeth Window` (`service/core/src/private_files.rs`): it closes
  the folder first, moves aside links and what others own, and never follows a link. It doesn't use
  `icacls /T`, which does. To use data that was moved aside, an administrator checks it, then copies
  (not moves) its files into the new folder while the service is stopped.
- **Server or client** (`docs/clustering.md`, Clients): a wizard page after the folder, defaulting
  to what this PC was (`%ProgramData%\Blueteeth\role`); silent installs take `/ROLE=server` or
  `/ROLE=client`. `--prepare-install` (above) saves it before the service starts. By hand it is
  `blueteeth-service.exe --set-role <role>`, as an administrator. On Linux there is no question: run
  `sudo -u blueteeth HOME=/var/lib/blueteeth blueteeth-service --set-role client` and restart the
  service.

  It also adds a Windows Firewall rule, "Blueteeth service", that lets connections in to
  `blueteeth-service.exe`: a service running as SYSTEM gets no "allow access" prompt, and without
  the rule nodes and other servers can't reach it (found 2026-12-17). Uninstall removes the rule.
  - *From where*: the PC's own networks and private addresses (those Remote access answers, with
    100.64/10 for Tailscale), so nodes on another subnet and VPNs work. Not from the internet.
  - *Public networks*: a task, on by default, "Also let nodes, other servers and Remote access in on
    networks Windows marks as Public". Windows marks many home networks so, and leaving them out
    would cut off nodes without a word. Clear it on a laptop used on public Wi-Fi; the choice is
    remembered for later setups, also those run from the window. With `/TASKS=` name
    `publicnetworks` to keep it.
  - With the task on, strangers on the same public Wi-Fi can reach the ports. What stops them is what
    stops anybody: a node's or server's key, or signing in.
  - *The program, not its ports*: they can be changed in the window, and a rule that fell behind would
    cut nodes off. The service listens on the network only on those ports, and only while Wi-Fi nodes,
    a cluster or Remote access are on.
  - The Linux packages open nothing in a firewall ([headless.md](headless.md) says what to open).

  After installing it runs `blueteeth-service.exe --install-service`, which creates or updates the
  service: automatic start (an upgrade keeps the start type the service has, such as Manual or
  Disabled); restarted by Windows on failure (after 5 s, 10 s and 60 s, the count
  reset after a day); and permissions (`sc sdset`) that let anyone signed in on the PC start, stop
  and query it. Then it starts the service, unless it was stopped when the setup began
  (`--leave-stopped`); if that fails, the last page says so. A setup that is cancelled or fails starts
  again the service and the tray it had stopped. One older than the installed version asks before
  it goes on, as it may not be able to read the newer settings; a silent one doesn't ask.
  `--uninstall-service` stops and removes it. Windows runs
  the service with `--service`; without that flag the same program runs as a plain program
  (development runs).
- **The window token** lives in `%ProgramData%\Blueteeth Window\window-token`, with `window-port`
  beside it. Everyone signed in (the Users group) can read that folder; only SYSTEM and
  Administrators can change it. At each start the service moves aside what anybody else put there,
  the folder itself included, and resets the permissions, so no one else keeps rights to it. Any signed-in user may open the window
  (owner decision), but only an administrator's has full control (below). Run as a program, the token is still in `%LOCALAPPDATA%\Blueteeth`; the tray
  reads whichever file was written last.
- **The signing keys** are in `%ProgramData%\Blueteeth\signing`, inside the private data folder. They
  moved there from `%LOCALAPPDATA%\Blueteeth\signing` in 0.3.0 (2026-12-17). Neither the installer nor
  the service takes a key from a user's folder any more: a program of that user's could have put its
  own there, and this PC would sign firmware with it.
- **The service crate**: `windows-service` (Mullvad, MIT OR Apache-2.0; owner approved). The
  project's own code still has no `unsafe`: the service entry function ignores its raw-pointer
  arguments instead of using the crate's macro.
- **Start with Windows**: the service always starts with Windows. The task (on by default) now
  only means the tray icon at sign-in (on an upgrade its box starts as the tray's own menu left
  it, not as it was at the last setup): it writes the tray's own `Run` value (`HKCU\…\Run`,
  "Blueteeth tray"), the same one the tray's menu toggles. **The tray no longer starts the service
  itself** when the Windows service is installed (Windows starts it at boot; if it is stopped,
  someone stopped it). A development build with no installed service still starts
  `blueteeth-service.exe` from beside the tray, as before. When the service is installed, the tray
  menu has a "Service" submenu with "Start the service", "Stop the service" and "Restart the
  service" (`sc.exe start/stop Blueteeth`, waiting up to 30 s). The post-install checkbox shows the
  tray icon, run as the original user.
- **usbip-win2 is bundled, pinned, and installed only if missing** (owner decision, 2026-12-16).
  It installs the same way as before; devices attach without anyone signed in, because the service
  is SYSTEM.
  - *Pinned*: `packaging/windows/usbip-win2.lock` names one release (now 0.9.8.1, x64): its URL,
    SHA-256 and the thumbprint of the certificate that signs it. `build-release.ps1` downloads it
    once to `%USERPROFILE%\.cache\blueteeth\downloads\usbip-win2-<version>\` and refuses to build
    unless the hash matches and the Authenticode signature is valid and from that certificate.
    The binary is never committed. To move to a newer release, change every line of the lock
    together and refresh `usbip-win2-LICENSE.txt` from that tag.
  - *Detected* from usbip-win2's own uninstall entry (its Inno AppId; `InstallLocation` and
    `DisplayVersion`), else `C:\Program Files\USBip\usbip.exe` and its file version.
  - *Missing*: a task (on by default) runs its setup elevated (`ShellExec` with `runas`, waiting
    for it), after checking the extracted file's SHA-256 again. *Older*: an "update" task, off
    by default. *Same or newer, or a version that can't be read*: nothing. Not offered on ARM64
    (the pinned setup is the x64 one).
  - *Switches* (read from its `userspace/innosetup/setup.iss` at the tag; it is Inno Setup 7.1):
    `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RESTARTEXITCODE=3010 /SP- /COMPONENTS="main,client"
    /TASKS="vcredist" /LOG=…`: no wizard or message boxes, only its fixed components (no GUI, SDK
    or symbols), with the Visual C++ runtime its programs need, logged to
    `{app}\usbip-win2-setup.log`. The administrator (UAC) prompt always appears; it shows
    usbip-win2's verified signer. Its setup restarts all USB 3 hubs (devices drop out briefly),
    and when it finds an older usbip-win2 it uninstalls that first.
  - *Driver prompt*: its drivers (`usbip2_filter`, `usbip2_ude`) are signed by "Microsoft Windows
    Hardware Compatibility Publisher" (checked on this PC's 0.9.8.1 install), so Windows' "Would
    you like to install this device software?" prompt shouldn't appear. Its script at the tag still
    has a check for Windows test-signing mode that would refuse to install; the published 0.9.8.1
    setup evidently doesn't enforce it (it installed here with test signing off). If a future
    release does, the run fails and the fallback below applies.
  - *Restart*: its setup always asks for one (`AlwaysRestart=yes`); after a successful run
    Blueteeth's setup asks for the restart at the end (`NeedRestart`), and honours `/NORESTART`.
  - *Declined or failed* (UAC refused, a non-zero exit other than 3010, or no usbip.exe of at
    least the pinned version afterwards): Blueteeth stays installed, and a page after installing says
    why, with the releases link (also offered at the end).
  - *Uninstall* leaves usbip-win2 installed and says so: remove it from Installed apps if nothing
    else uses it.
  - *Licence*: usbip-win2 is **BSD 2-Clause** (its `LICENSE.txt` at the tag; earlier notes here
    said GPL-3.0, which was wrong). That allows redistributing the binary if its copyright notice,
    conditions and disclaimer go with it. The installer's licence page shows Blueteeth's licence (GPL 3.0),
    then a notice naming the bundled version, its download URL and hash, its source at
    <https://github.com/vadimgrn/usbip-win2/tree/v.0.9.8.1>, and its licence text. The same notice
    is installed as `{app}\usbip-win2\NOTICE.txt`. The two are
    separate programs in one installer, so each keeps its own licence.
  - Size: the setup is about 30 MB, of which usbip-win2's is 25 MB (stored as is).
- **Firmware**: every board's UF2 files the release built go to `firmware\<board>\` beside the
  service; Nodes → Set up and update offers `firmware\pimoroni\blueteeth_m4.uf2` when no development build
  exists. ESP32 boards get `firmware\esp32_<board>\`: the app image (`roambt_esp32_<board>.bin`,
  for updates) plus `flasher_args.json` and the files it names (bootloader, partition table,
  update data), which Nodes → Set up and update writes to a new board (`docs/esp32.md`).
- **Shortcuts**: Start menu "Blueteeth" runs `blueteeth-tray.exe --open` (opens the window) and "Blueteeth
  tray". The uninstaller stops both programs, removes the `Run` value and the program folder;
  settings and keys in `%ProgramData%\Blueteeth` stay (as with the Linux packages), and the
  uninstaller says where they are. It runs `--uninstall-service` first, then `--give-back-adapters`,
  which gives Windows back the Bluetooth adapters that were used as nodes.
- **Upgrading from the window** (`docs/releases.md`; `service/src/upgrade/system.rs`): the service,
  LocalSystem, downloads the setup into `%ProgramData%\Blueteeth\upgrade`, which only it and
  administrators can enter, keeps the file from being changed while it checks it once more, and
  starts it with `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /NOCANCEL /NORESTARTAPPLICATIONS
  /SELFUPGRADE=1 /LOG=%ProgramData%\Blueteeth\upgrade-setup.log`. The setup goes on when it stops the
  service that started it. The folder is emptied ten minutes after the next start.
  - `/SELFUPGRADE=1` leaves out what needs somebody at the PC, or belongs to them: the start-up task
    (HKCU would be SYSTEM's), and installing or updating usbip-win2 (USB devices would drop, and it
    wants Windows restarted). The role comes from the role file, as in any silent setup.
  - **The tray** isn't ended, as SYSTEM can't start it again in anybody's session. Its running
    program is renamed to `blueteeth-tray.old-<time>.exe`; within a few seconds the tray sees that a
    new one took its place, starts it as its own user and ends (`tray/src/renewal.rs`). Later setups
    and the uninstaller delete the renamed ones. Linux trays do the same after a package upgrade.
  - If the setup fails after stopping the service, it puts the tray back and starts the service.
- **Icons**: none yet (Windows' default); a `.ico` from the brand mark is for the branding session.
- **Signing (later, not now)**: sign `blueteeth-service.exe`, `blueteeth-tray.exe` and the setup with
  `signtool` through Inno Setup's `SignTool=` directive (it signs the uninstaller too), with an
  OV/EV code-signing certificate or Azure Trusted Signing, timestamped. Until then SmartScreen
  warns on first run. Release manifests are already signed with the release key
  (`docs/releases.md`); that is independent of Authenticode.

**Linux:** a systemd system unit since 0.3.1 (below), as the Windows service.

### The software node (2026-12-17)

`build-release.ps1` builds `blueteeth-pc` (the tunnel variant, `firmware/pc`, BTstack as
`firmware/libs.cmake` pins it) and stages it in `software-node\` with Realtek's two firmware files for the
RTL8761B family and `THIRD-PARTY-LICENSES.txt`; the installer copies that folder to
`{app}\software-node`. `-SkipSoftwareNode` leaves it out.

- **Realtek's files** are pinned in `packaging/windows/realtek-firmware.lock` (linux-firmware
  commit, each file's SHA-256, the firmware version): downloaded once into
  `~/.cache/blueteeth/downloads/`, checked every build, shipped unmodified under their published
  names (the node reads them so). Realtek's licence (`LICENCE.rtlwifi_firmware.txt` at that commit,
  also pinned): redistribution in binary form only, without modification, with its notice; no
  endorsement; no reverse engineering; its patent licence covers use with an OSI-approved
  operating system only. The shipped files are never changed; for the shared address the node
  writes its own changed copy of the 6-byte config file (plus one address entry) into its private
  data folder on the user's PC and loads that. Nothing changed is passed on, but the licence
  permits use only "without modification", so that copy is a question for the owner.
  Setting the address by a command instead was looked into (2026-12-17): no documented Realtek
  command sets the RTL8761B's address. BTstack's Realtek driver marks it unsupported, and Linux's
  `btrtl.c` has no address setter (its vendor commands only download firmware, read the ROM
  version, read a register, drop the firmware and take a core dump). The changed config copy is
  the only known way. **Decided by the owner (2026-12-17): ship this way**, with the shipped
  files unmodified and the changed copy made only on the user's PC.
- The pinned version is 0x09A98A6B (commit `45dc5f0b8e2f`), what every passing test ran.
  `build-release.ps1` builds the node with the C runtime built in (`/MT`), so no runtime is
  installed.
- **BTstack** allows personal, non-commercial use only (its clause 4), so the software node does
  too; `LICENSE-EXCEPTION.txt` lets it be combined with Blueteeth. Its notice and Realtek's are in
  `software-node\THIRD-PARTY-LICENSES.txt` and on the installer's licence page.
- **blueteeth-winusb** (`firmware/pc/winusb`) is staged beside the node: it gives the adapter
  Windows' WinUSB driver, and gives it back. Built on libwdi 1.5.1 (the library inside Zadig,
  LGPL-3.0), which CMake fetches at a pinned commit, so the build PC needs Git. Its INF uses
  Windows' own `winusb.inf`; nothing else is installed. libwdi's licence is in
  `THIRD-PARTY-LICENSES.txt` and on the licence page. How it's used: `docs/pc-adapter-plan.md` §13.

- **On Linux** `packaging/linux/software-node.sh` builds it inside the package's build container and
  puts it, with the same two Realtek files, in `/usr/libexec/blueteeth/software-node/`. BTstack is
  fetched and checked by `firmware/libs.cmake` and Realtek's files by the same lock file. Its build
  folder is kept in the package's target volume. It links to
  the distribution's libusb-1.0. The script stops if the adapters in `firmware/pc/pc_adapter.h` and
  in `70-blueteeth.rules` differ. No driver is installed: the program detaches `btusb` through
  usbfs, which needs only the right to open the device.

## Linux: one .deb, one .rpm

Built by `packaging/linux/build-packages.sh` inside containers: the `.deb` on Ubuntu 24.04 LTS
(the oldest glibc of the targets, so the one `.deb` runs on Ubuntu LTS and Debian stable), the
`.rpm` on the current Fedora. Plain `dpkg-deb` and a small `rpmbuild` spec over one shared
layout (`packaging/linux/stage.sh`) rather than `cargo-deb`/`cargo-generate-rpm`: no packaging
metadata in the crates' `Cargo.toml` (shared by several people), one file list for both formats,
and the distribution's own tools compute the library dependencies.

| File | Installed as | Why |
|---|---|---|
| `blueteeth-service`, `blueteeth-tray` | `/usr/bin/` | |
| `blueteeth-setup` | `/usr/bin/` | joining a cluster and phone access from a terminal, for a server without a desktop ([headless.md](headless.md)) |
| `blueteeth.service` | `/usr/lib/systemd/system/` | the service, **a systemd system service** started at boot (as the Windows service), as its own `blueteeth` user; enabled and started when the package is first installed (below) |
| `blueteeth.sysusers` | `/usr/lib/sysusers.d/blueteeth.conf` | that user (no sign-in, home `/var/lib/blueteeth`), in `dialout` for the ESP32 nodes' serial ports |
| `blueteeth-usbip@.service`, `blueteeth-usbip` | `/usr/lib/systemd/system/`, `/usr/libexec/blueteeth/` | attaching as root (below) |
| `50-blueteeth-usbip.rules` | `/usr/share/polkit-1/rules.d/` | lets the `blueteeth` user (and the active local user, for a run of the service as themselves) start/stop that unit only |
| `blueteeth-wifi-quiet@.service`, `blueteeth-wifi-quiet`, `50-blueteeth-wifi-quiet.rules` | as the attach helper's | holding off Wi-Fi scans while playing (docs/wifi-quiet.md) |
| `blueteeth-upgrade.service`, `50-blueteeth-upgrade.rules` | `/usr/lib/systemd/system/`, `/usr/share/polkit-1/rules.d/` | installing a new version when asked in the window (below) |
| `modules-load.conf` | `/usr/lib/modules-load.d/blueteeth.conf` | loads `vhci-hcd` at boot |
| `70-blueteeth.rules` | `/usr/lib/udev/rules.d/` | the nodes (1209:0002) to the `blueteeth` group, plus `uaccess` on them and on USB-serial ports with an FTDI, CP210x, CH34x or Espressif chip (ESP32 nodes), for a run of the service as the person at the computer; and the supported Bluetooth adapters to the `blueteeth` group |
| `software-node/` | `/usr/libexec/blueteeth/` | a PC's own adapter as a node (above) |
| `blueteeth.desktop` | `/usr/share/applications/` | app menu "Blueteeth": `blueteeth-tray --open`, which also shows the tray icon if there is none |
| `blueteeth-tray.desktop` | `/etc/xdg/autostart/` | the tray at sign-in; the tray's menu overrides it per user in `~/.config/autostart` |
| brand mark | `/usr/share/icons/hicolor/scalable/apps/blueteeth.svg` | |
| firmware | `/usr/share/blueteeth/firmware/<board>/` | as on Windows |
| `LICENSE.txt`, `LICENSE-EXCEPTION.txt`, `THIRD-PARTY-LICENSES.txt`, `THIRD-PARTY-LICENSES-firmware.txt` | `/usr/share/licenses/blueteeth/` | GPL 3.0 and its additional permission for the firmware, the firmware's libraries, and every crate built in with its licence files (`packaging/third-party-licenses.py`) |

Dependencies: `usbip` (Debian, Fedora) or `linux-tools-generic` (Ubuntu, which has no `usbip`
package), `polkitd`/`polkit`, `systemd`, `kmod`, and the X libraries the tray loads by name
(libX11, libX11-xcb, libXcursor, libXi, libxkbcommon-x11: dependency tools can't see those);
recommended `libnotify-bin`/`libnotify` (for `notify-send`), `xdg-utils` and
`x11-utils`/`xprop` (automations: programs with a window, and full screen). The tray uses the StatusNotifierItem tray (`tray-icon`'s `ksni`
backend, no GTK): KDE, Cinnamon, Xfce and Ubuntu's GNOME show it; plain GNOME (Fedora
Workstation) needs the AppIndicator extension.

Data on Linux: the service's settings, keys, pairings and logs are in `/var/lib/blueteeth`
(the unit's `StateDirectory`, 0700, the `blueteeth` user's; inside it `.config/blueteeth/` and
`.local/share/blueteeth/` as in a home folder). The window's token and port are in
`/run/blueteeth-window/` (`RuntimeDirectory`, 0755, files 0644), which the tray of whoever is
signed in reads, as `%ProgramData%\Blueteeth Window` on Windows ("any signed-in user", owner
2026-12-17; full control only for administrators, "Who controls the window"); the unit names it in `BLUETEETH_WINDOW_DIR`. The unit also has `ProtectSystem=strict`,
`ProtectHome=yes`, `PrivateTmp=yes` and `NoNewPrivileges=yes`. Removing the package leaves
`/var/lib/blueteeth` and the user; delete them to clear everything.

**Upgrades keep your choices.** The first install enables the service and starts it; so does an
install after the package was removed. An upgrade leaves it enabled or disabled as it was, and
restarts it only if it was running.

From 0.3.0 and before (a user service): the package stops enabling the user unit. Settings in
`~/.config/blueteeth` aren't moved (owner, 2026-12-16: backwards compatibility isn't a concern);
to keep them, copy that folder to `/var/lib/blueteeth/.config/blueteeth` (owned by `blueteeth`)
before the service's first start.

**Not checked yet (needs hardware):** writing a Pico's update drive. The service looks under
`/media` and `/run/media/<user>`; a drive the desktop mounts for the signed-in person
(`/run/media/<person>/RP2350`) isn't the `blueteeth` user's to write, so first flashes and
drive-based updates may need the window's own steps (or a udisks rule) on Linux.

### Who controls the window

Full control is for the PC's local administrators (owner, 2026-12-25). Any other account sees the
devices, nodes and signal, moves and reconnects devices, and runs quick switches. It doesn't get
settings of the service, firmware, accounts, adapters, the cluster, pairing, exports, automations,
the log, diagnostics, or live controls and typed keys. The service enforces it on every route
(`lan::role_allows`, which refuses what it doesn't name) and picks what the state holds from a list
(`web/limited.rs`); the page only follows.

The service asks the system whose program is at the other end of each connection
(`web/caller.rs`):

- *Windows* (`platform/src/peer.rs`): the connection's process, and whether its token has the
  Administrators group (`S-1-5-32-544`, so whatever Windows calls it). An administrator's programs
  that aren't elevated count: there the group is in the token for refusals only. Windows has put
  nested and domain or Entra groups in the token already, so there is no list of members to keep. A
  change of membership counts from the next sign-in to Windows, as everywhere in Windows.
- *Linux*: the connection's user (`/proc/net/tcp`), and whether `id` puts them in `sudo`, `wheel` or
  `admin`: those polkit takes for administrators on Debian, Ubuntu and Fedora.
- Run as a program instead of a service, the one who runs it has full control.
- An answer is kept 60 s for a connection. If the system can't say, the window is limited.
- SYSTEM and root don't count over a connection: a proxy or port forward that runs as them would
  speak for anybody. They have the other way in.

*The other way in* is a second token, made at each start, that gives full control to whoever sends it.
It is in `%ProgramData%\Blueteeth\admin-token` (SYSTEM and Administrators, so only an elevated
program of an administrator's), or `/var/lib/blueteeth/admin-token` (0600), and is never handed out.
`sudo blueteeth-setup window` shows an address with it. On Windows, in a PowerShell run as
administrator: `'http://127.0.0.1:47800/#t=' + (Get-Content $env:ProgramData\Blueteeth\admin-token)`.

So the token on a browser's command line, which other accounts on the PC may see, is worth no more
than theirs. The tray, shortcuts and bookmarks work as before, also a 0.9.4 tray with a newer service.

What remains:

- **USB/IP on `127.0.0.1:3240` has no sign-in**: the protocol has none, and `usbip attach` couldn't
  use one. Any program on the PC can list the virtual devices and take one that isn't attached; it
  then gets that device's input, keys typed on a keyboard too, until it lets go. Blueteeth attaches a
  device as soon as it connects, and refuses a second client while it's attached, so this needs a
  device whose attaching failed or that was just replugged. It is never reachable from the network.
- On Windows anyone signed in may stop and start the service (`sc sdset`, above). While it's stopped
  another program could listen on its ports and show a window of its own.
- A program that runs in an administrator's account has that account's control, here as elsewhere.

### Attaching without root

`vhci-hcd` takes devices only from root; the service runs as the user. **Decision: a systemd
template unit plus a polkit rule** (no setuid helper, no sudoers):

- `blueteeth-usbip@<port>-<busid>.service` (root, oneshot) runs
  `usbip --tcp-port <port> attach -r 127.0.0.1 -b <busid>`, and on stop detaches that device. The
  address is fixed: it can only attach from a USB/IP server on this computer (the service's own,
  on `advanced.usbip_port`). The helper script checks the instance's format again, and
  that the server listening on that port is the installed `/usr/bin/blueteeth-service` **run by the
  `blueteeth` user**: otherwise any program could listen on a port, or load itself into a
  `blueteeth-service` it starts, and have root attach a made-up USB device.
- The polkit rule allows `start`/`stop` of units matching exactly that name pattern, without a
  password, for the `blueteeth` user (the system service), or a **local, active** session.
- **Running the service as yourself** (development, or instead of the system service): everything
  works except attaching, which the helper refuses ("isn't the Blueteeth service", in
  `journalctl -u 'blueteeth-usbip@*'`), until an administrator allows your user. Run
  `sudo systemctl edit blueteeth-usbip@.service` and add (more users: separated by spaces, the
  whole value in double quotes):

  ```ini
  [Service]
  Environment=BLUETEETH_USBIP_USERS=you
  ```

  Any program that user runs can then have root attach any USB device, a keyboard included, so
  only allow a user you would trust with that. `sudo systemctl revert blueteeth-usbip@.service`
  takes it back. It has to be the installed `/usr/bin/blueteeth-service`, as ever. Without the
  drop-in, `usbip` can still be run by hand as root (the service logs the command with
  `--no-attach`).
- The service (`blueteeth::linux_attach`) runs `systemctl start --no-ask-password …` on its attach
  thread and `stop` to detach; at start it stops any left from an earlier run.

### Upgrading from the window

The service has no privileges (`NoNewPrivileges`, `ProtectSystem=strict`), and installing a package
takes root. **As with attaching: a fixed unit that runs as root, and a narrow polkit rule.**

- The service leaves the release's manifest and the package in `/var/lib/blueteeth/upgrade` and runs
  `systemctl start blueteeth-upgrade.service`. The rule allows exactly that: the `blueteeth` user,
  that unit, `start`. Not somebody signed in, not `stop`, and nothing can be passed along.
- The unit runs `blueteeth-service --install-upgrade` as root, which **believes nothing the service
  says**, as the service may have been broken into:
  - it reads the two files through a process of the `blueteeth` user, so a link planted there reaches
    nothing that user couldn't read, and copies them into `/var/cache/blueteeth-upgrade`, which only
    root can enter. Everything after is about that copy, so it can't be swapped once checked;
  - both signatures must be by the key built in, or by the administrator's
    `/etc/blueteeth/release-key.pub` (`docs/releases.md`), never by a key in the service's folder;
  - the version must be newer than the installed package's and its own; size and SHA-256 must be the
    signed ones; and the package must say it is `blueteeth`, that version, for this kind of PC;
  - then it installs: `rpm -U` when nothing else is needed, else `dnf install`; or `apt-get install`
    (keeping changed configuration files). These check no signature on Blueteeth's package: it has
    none, and the release's covers its bytes. What dnf or apt fetches besides is checked as the
    system has it set (`--setopt=localpkg_gpgcheck=0` leaves out only the local file).
  - programs are run by full path, from the system's own folders.
- The package's own scripts restart the service (`try-restart`), as by hand. How it went is in
  `/run/blueteeth-upgrade/result.json`, which only root writes, and in
  `journalctl -u blueteeth-upgrade`.
- What a broken service can still do with this: have a genuine, newer, signed Blueteeth installed.

To check on real hardware (not possible in containers): that polkit treats the user service as
the active session's (polkit falls back to the user's graphical session for processes outside a
session); otherwise add the user's service to the session or widen the rule to the user's own
units.

Other Linux behaviour: the window opens in a Chromium-family browser's `--app` window when one is
installed (else `xdg-open`), notifications use `notify-send`, start at sign-in is XDG autostart.

## Building a release

1. On Windows: `packaging\build-release.ps1 [-OutDir <dir>]` (default
   `%USERPROFILE%\.cache\blueteeth\dist\<version>`, outside the synced folder): release service and
   tray, firmware for every board (`pimoroni`, `pico2_w`, `pico_w`, and `esp32_atom_u` with ESP-IDF
   v5.5 from `-IdfPath`, `IDF_PATH` or `%USERPROFILE%\esp\esp-idf`; a board that fails to build is
   reported in the summary, the rest go on), the installer, `SHA256SUMS.txt`, and an unsigned
   `release-manifest.json` draft. Needs Inno Setup 6 (per user:
   `winget install JRSoftware.InnoSetup --scope user`).
   - What it needs (tools, the Pico SDK, ESP-IDF, the signing public key, the lock files) is
     checked first, and everything missing is listed at once. With `-AllowMissingBoards`, ESP-IDF
     may be missing.
   - The service, tray, software node and every board's firmware build at the same time.
   - The crates go to `%USERPROFILE%\.cache\blueteeth\target-release`, or `BLUETEETH_RELEASE_TARGET`
     if set (not `CARGO_TARGET_DIR`, which is for day-to-day builds). The software node and
     blueteeth-winusb are built in `%USERPROFILE%\.cache\blueteeth\build\`, kept between releases.
   - The firmware images have their version in `firmware\firmware-version.txt`. `-FirmwareFrom`
     takes only images whose file names the source tree's firmware version.
2. In WSL (or any Linux with podman or docker): `packaging/test-release.sh --firmware
   <OutDir>/firmware` builds the `.deb` and `.rpm` with that firmware and runs the container tests
   (below). Packages go to `~/.cache/blueteeth/dist/linux` unless `--out` says otherwise.
3. Check the manifest's `notes_url` (filled in as the version's GitHub release page), sign it with the
   new build's program, naming the setup, the `.rpm` and the `.deb` (`docs/releases.md`; the script
   prints the command), and publish them together.

Servers upgrade themselves to it when asked in the window ([releases.md](releases.md)), so the
manifest has to name every installer, signed, and be published with those very files.

## Container tests

`packaging/test-release.sh --firmware DIR | --no-firmware [--engine podman|docker]
[--upgrade-test]`, one command, under WSL (Fedora with podman) or any Linux. `--firmware` is
`build-release.ps1`'s `firmware` folder; `--no-firmware` builds packages without node firmware (not
for a release), and the summary warns of it. Cargo's downloads and build output are kept in volumes
(`blueteeth-cargo-*`, `blueteeth-target-*`), so later runs are quick. It builds from a copy of the
working tree (`service`, `tray`, `packaging`, `protocol`, `firmware/signing`, the brand mark and this
file), uncommitted changes included: run it from a clean checkout for a release. Logs go to
`<out>/logs`; the script exits non-zero if anything failed. From Windows:
`wsl -d FedoraLinux-45 -u root -- bash -c 'cd "/mnt/c/…/Bluetooth roaming project" && bash
packaging/test-release.sh --firmware "/mnt/c/…/dist/<version>/firmware"'`.

What doesn't depend on each other runs at the same time: the `.rpm` and the `.deb`, in each of them
the service, the tray and the software node, and each package's test as soon as it is there.
`build-release.ps1` can run beside it, given firmware built before (`--firmware`, `-FirmwareFrom`), or with
`--wait-firmware` while it still builds the firmware, as `publish-dev.ps1` does.

Only tests whose failure would leave somebody with a computer they can't easily put right are run
(owner, 2026-12-24):

- **Each package installs and runs** (`containers/smoke-test.sh`, in a clean Fedora and a clean
  Debian). A server may have no screen, and upgrades itself: with a missing library or a service that
  doesn't start, its window is gone, and with it the way to mend it. Checks that the package installs
  with its dependencies, the programs start, the units parse and are on at boot, the service answers
  with its token and refuses without, others can't read its settings, nothing is setuid, and it
  installs over itself.
- **Upgrading from the window** (`containers/upgrade/`), only with `--upgrade-test`: when upgrading
  itself changed. `build-release.ps1` looks at what changed since the last release and says whether it's
  needed. A release that can't upgrade can't be mended by an upgrade, and part of it runs as root on
  a file from the internet. It builds the packages a second time one version higher, and
  installs the older ones in containers with systemd and polkit running: servers on Fedora and Debian,
  a client on Ubuntu, and a server that is switched off. An HTTPS server with a CA of its own is the
  Update address, and a made-up key in `/etc/blueteeth/release-key.pub` signs. On Fedora and Debian:
  a file with a wrong hash, an edited manifest, another key, a manifest without installers, none at
  all, the same version, an older one and a mislabelled package are refused, by the service and,
  started past it as the service's user, by the root part, which also refuses a link to
  `/etc/shadow` and a signature by the service's own key; and nobody else may start the unit. Then one
  press on one server upgrades the others, the client and itself in turn, and names the one that was off.

On Windows only the Defender scan (below) is run, because it has removed the service from a PC before.

What containers can't test: SELinux during an upgrade, the Windows setup, attaching (`vhci-hcd`), polkit for a signed-in user, udev at run time, the tray's icon,
real nodes. Those are hardware tests.

## Microsoft Defender

The Windows programs aren't signed with a certificate Windows knows, so Defender judges them by what
they look like and do. On 2026-12-24 it took the first build of 0.8.0 for `Trojan:Win32/Bearfoos.A!ml`
(`!ml`: a guess by machine learning) and removed the service from the PC. That program had no name,
version or publisher in it at all.

- **Every program says what it is**: name, version, publisher and licence, under Properties → Details
  (`packaging/windows/version_info.rs`, included by the two `build.rs`).
- **`build-release.ps1` scans** the service, the tray, the software node, blueteeth-winusb and the
  setup, changing nothing. If Defender flags one, the build fails: don't release it. Report it as a wrong detection at
  <https://www.microsoft.com/en-us/wdsi/filesubmission>, and never tell people to turn Defender off.
- A clean scan isn't a promise: Defender also judges a program while it runs, and its rules change.
