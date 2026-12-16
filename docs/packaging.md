# Packaging and releases

How Roamba is packaged for Windows, Fedora and Debian/Ubuntu, and how a release is built and
tested. Files: `packaging/`. Decided 2026-12-16 (owner approved new tools for this).

**Release work only.** Day to day the project builds the Pimoroni board and Windows. The other
boards (Pico 2 W, Pico W), the Linux builds and the container tests run **only at a release**,
from `packaging/build-release.ps1` and `packaging/test-release.sh`. Nothing that runs day to day
(default scripts, tests, CMake presets, hooks) builds another board or Linux.

## Versions

- **Roamba's version** is the `version` in `service/Cargo.toml`; `tray/Cargo.toml` must say the
  same (both release scripts refuse to build otherwise). The installer, the packages, the release
  manifest and the update check all take it from there. Bump both for a release.
- **The firmware** keeps its own version (`ROAMBA_VERSION_*` in `firmware/CMakeLists.txt`): nodes
  and the service compare firmware versions, not app versions. A release bundles whatever
  firmware version the tree builds, and says so (manifest `firmware_version`).

## Windows: Inno Setup, per user

`packaging/windows/roamba.iss` → `Roamba-<version>-setup.exe`.

- **Inno Setup 6, not MSI/WiX.** WiX v4+ needs the .NET SDK (an admin install here) and per-user
  MSIs are awkward; Inno Setup installs per user without admin (`winget --scope user`), builds one
  small `.exe`, has a scripting step to detect usbip-win2, and its licence allows any use.
- **Per user, no admin** (`PrivilegesRequired=lowest`, into
  `%LOCALAPPDATA%\Programs\Roamba`): the service runs as the signed-in user, as it does today
  (data in `%ProgramData%\Roamba` locked to that user, token in `%LOCALAPPDATA%\Roamba`). A
  per-machine install would add nothing until the service becomes a Windows service (M9).
- **Start with Windows**: a task (on by default) writes the tray's own `Run` value
  (`HKCU\…\Run`, "Roamba tray"), the same one the tray's menu toggles. **The tray starts the
  service**: when it doesn't answer at tray start, the tray runs `roamba-service.exe` from its own
  folder with no console window (development builds have no service beside the tray, so nothing
  changes there).
- **usbip-win2 is a prerequisite, not bundled.** It is a signed kernel driver whose installer
  needs admin, and it is GPL-3.0; Roamba's installer only detects it
  (`C:\Program Files\USBip\usbip.exe`) and, if missing, says so with a link to its releases page.
  Roamba installs and runs without it (devices are then exported but not attached).
- **Firmware**: every board's UF2 files the release built go to `firmware\<board>\` beside the
  service; the Firmware page offers `firmware\pimoroni\roamba_m4.uf2` when no development build
  exists.
- **Shortcuts**: Start menu "Roamba" runs `roamba-tray.exe --open` (opens the window) and "Roamba
  tray". The uninstaller stops both programs, removes the `Run` value and the program folder;
  settings and keys in `%ProgramData%\Roamba` and `%LOCALAPPDATA%\Roamba` stay (as with the
  Linux packages), and the uninstaller says where they are.
- **Icons**: none yet (Windows' default); a `.ico` from the brand mark is for the branding session.
- **Signing (later, not now)**: sign `roamba-service.exe`, `roamba-tray.exe` and the setup with
  `signtool` through Inno Setup's `SignTool=` directive (it signs the uninstaller too), with an
  OV/EV code-signing certificate or Azure Trusted Signing, timestamped. Until then SmartScreen
  warns on first run. Release manifests are already signed with the release key
  (`docs/releases.md`); that is independent of Authenticode.

## Linux: one .deb, one .rpm

Built by `packaging/linux/build-packages.sh` inside containers: the `.deb` on Ubuntu 24.04 LTS
(the oldest glibc of the targets, so the one `.deb` runs on Ubuntu LTS and Debian stable), the
`.rpm` on the current Fedora. Plain `dpkg-deb` and a small `rpmbuild` spec over one shared
layout (`packaging/linux/stage.sh`) rather than `cargo-deb`/`cargo-generate-rpm`: no packaging
metadata in the crates' `Cargo.toml` (shared by several people), one file list for both formats,
and the distribution's own tools compute the library dependencies.

| File | Installed as | Why |
|---|---|---|
| `roamba-service`, `roamba-tray` | `/usr/bin/` | |
| `roamba.service` | `/usr/lib/systemd/user/` | the service, **a systemd user service** (runs as the user, as on Windows), enabled for every user by the package (`systemctl --global enable`) |
| `roamba-usbip@.service`, `roamba-usbip` | `/usr/lib/systemd/system/`, `/usr/libexec/roamba/` | attaching as root (below) |
| `50-roamba-usbip.rules` | `/usr/share/polkit-1/rules.d/` | lets the active local user start/stop that unit only |
| `modules-load.conf` | `/usr/lib/modules-load.d/roamba.conf` | loads `vhci-hcd` at boot |
| `70-roamba.rules` | `/usr/lib/udev/rules.d/` | `uaccess` on the nodes (1209:0002), so the user's service can open them |
| `roamba.desktop` | `/usr/share/applications/` | app menu "Roamba": `roamba-tray --open` |
| `roamba-tray.desktop` | `/etc/xdg/autostart/` | the tray at sign-in; the tray's menu overrides it per user in `~/.config/autostart` |
| brand mark | `/usr/share/icons/hicolor/scalable/apps/roamba.svg` | |
| firmware | `/usr/share/roamba/firmware/<board>/` | as on Windows |
| `LICENSE.txt`, `THIRD-PARTY-LICENSES.txt` | `/usr/share/licenses/roamba/` | MIT, and every crate built in with its licence files (`packaging/third-party-licenses.py`) |

Dependencies: `usbip` (Debian, Fedora) or `linux-tools-generic` (Ubuntu, which has no `usbip`
package), `polkitd`/`polkit`, `systemd`, `kmod`; recommended `libnotify-bin`/`libnotify` (for
`notify-send`) and `xdg-utils`. The tray uses the StatusNotifierItem tray (`tray-icon`'s `ksni`
backend, no GTK): KDE, Cinnamon, Xfce and Ubuntu's GNOME show it; plain GNOME (Fedora
Workstation) needs the AppIndicator extension.

Data on Linux, per user: settings `~/.config/roamba/` (0700, files 0600), keys
`~/.config/roamba/secrets/` (0700), token and signing key `~/.local/share/roamba/` (0700).
Removing the package leaves them, like any per-user data; delete those folders to clear them.

### Attaching without root

`vhci-hcd` takes devices only from root; the service runs as the user. **Decision: a systemd
template unit plus a polkit rule** (no setuid helper, no sudoers):

- `roamba-usbip@<port>-<busid>.service` (root, oneshot) runs
  `usbip --tcp-port <port> attach -r 127.0.0.1 -b <busid>`, and on stop detaches that device. The
  address is fixed: it can only attach from a USB/IP server on this computer (the service's own,
  on `advanced.usbip_port`). The helper script checks the instance's format again.
- The polkit rule allows `start`/`stop` of units matching exactly that name pattern, without a
  password, for a **local, active** session only.
- The service (`roamba::linux_attach`) runs `systemctl start --no-ask-password …` on its attach
  thread and `stop` to detach; at start it stops any left from an earlier run.

To check on real hardware (not possible in containers): that polkit treats the user service as
the active session's (polkit falls back to the user's graphical session for processes outside a
session); otherwise add the user's service to the session or widen the rule to the user's own
units.

Other Linux behaviour: the window opens in a Chromium-family browser's `--app` window when one is
installed (else `xdg-open`), notifications use `notify-send`, start at sign-in is XDG autostart.

## Building a release

1. On Windows: `packaging\build-release.ps1 [-OutDir <dir>]` (default
   `%USERPROFILE%\.cache\roamba\dist\<version>`, outside the synced folder): release service and
   tray, firmware for every board (`pimoroni`, `pico2_w`, `pico_w`; a board that fails to build is
   reported in the summary, the rest go on), the installer, `SHA256SUMS.txt`, and an unsigned
   `release-manifest.json` draft. Needs Inno Setup 6 (per user:
   `winget install JRSoftware.InnoSetup --scope user`).
2. In WSL (or any Linux with podman or docker): `packaging/test-release.sh --firmware
   <OutDir>/firmware` builds the `.deb` and `.rpm` with that firmware and runs the container tests
   (below). Packages go to `~/.cache/roamba/dist/linux` unless `--out` says otherwise.
3. Sign the manifest (`docs/releases.md`) after setting its `notes_url`, and publish.

The update check (`docs/releases.md`) only says that a version exists; the manifest's
`service_sha256` is the Windows `roamba-service.exe` (the script fills it in). The Linux packages
are updated by downloading the new package; when the manifest grows per-platform hashes, the
release script is the place that computes them.

## Container tests

`packaging/test-release.sh [--engine podman|docker] [--only fedora,debian,ubuntu,multi]`, one
command, under WSL (Fedora with podman) or any Linux. Cargo's downloads and build output are kept
in volumes (`roamba-cargo-*`, `roamba-target-*`), so later runs are quick. It builds from a copy of
the working tree (`service`, `tray`, `packaging`, `protocol`, `firmware/signing`, the brand mark and
this file), uncommitted changes included: run it from a clean checkout for a release. Logs and a
results table go to `<out>/logs`; the script exits non-zero if any test failed. From Windows:
`wsl -d FedoraLinux-45 -u root -- bash -c 'cd "/mnt/c/…/Bluetooth roaming project" && bash
packaging/test-release.sh'`.

- **fedora / debian / ubuntu** (`containers/smoke-test.sh`, in a clean image): installs the package
  with its dependencies; checks every file, permissions, no setuid files, every library present;
  `systemd-analyze verify` on both units, `udevadm verify` on the rule, `desktop-file-validate`;
  the helper refuses a bad bus ID; runs the service as a user with `--no-attach` and checks the
  window answers on 127.0.0.1:47800 with the token (401 without), a setting saves, token and
  settings files are 0600 in 0700 folders; removes the package and checks nothing is left and the
  user service is no longer enabled.
- **multi** (`containers/multi-computer/`): three services (main, desk, den) in containers on one
  network, built from the `.rpm`, `--no-attach` (containers have no `vhci-hcd`), driven through
  their HTTP APIs: desk and den join main with codes; a fake node (`roamba-fake-node`, the
  service's `fake-node` feature, test builds only) connects to main over the network link with a
  DualShock 4; the pad is routed to desk and appears there and nowhere else; desk's player light
  comes back to the fake node as an output report; it moves to den; removing den sends it back to
  main; the pad leaving is seen on main.

What containers can't test: attaching (`vhci-hcd`), polkit and udev at run time, the tray's icon,
real nodes. Those are hardware tests.
