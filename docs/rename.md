# The renames: Roamba, Roam BT, Blueteeth

The project was **Roamba** from 2026-12-15, **Roam BT** from 2026-12-16, and the owner renamed it
**Blueteeth** later that day. This page lists what changed in the last rename, what deliberately
keeps an older name and why, and how the data moves. The first rename's own notes follow below.
`bt-roaming-plan.md`, `HANDOFF.md`, `docs/research/` and `docs/gui-mockup/` keep the names of
their time.

## Roam BT to Blueteeth

Done like the rename before it. `Roam BT` and `RoamBT` became `Blueteeth`, `roambt` became
`blueteeth`, `ROAMBT_*` became `BLUETEETH_*`: the window, tray, guide, node pages, USB strings,
crates and programs (`blueteeth-service`, `blueteeth-tray`), firmware
images (`blueteeth_m4.uf2`, `blueteeth_pt.uf2`, from 0.11.37), build folders
(`~/.cache/blueteeth`), data folders, installer and packages, the setup network
(`Blueteeth-setup-XXXX`) and the environment variables. In the wordmark "Blue" has the brand
colour.

**Still accepted** (each older name works, new ones are written):

| What | Older names |
|---|---|
| Window token header | `X-RoamBT-Token`, `X-Roamba-Token` |
| Phone session cookie (signed-in phones stay signed in) | `__Host-roambt`, `__Host-roamba` |
| Pairings files | `.roambt`, `.roamba` |
| Daily logs (pruned by age) | `roambt-<date>.log`, `roamba-<date>.log` |
| Node firmware images | `roambt_m4`, `roamba_m4` |
| The window's theme choice | `roambt-theme`, `roamba-theme` |

**Keeps the name `roambt`:**

- The ESP32 image's project name, `roambt_esp32_<board>` (`firmware/esp32/CMakeLists.txt`,
  `ota_esp32.c`, `service/core/src/firmware.rs`). A node takes only an update with the project name it
  runs, so a renamed image would be refused by every ESP32 node in use.
- The MQTT base topic of a setup made before: it's in the settings file. New ones get `blueteeth`.
- Nothing else: the repository became <https://github.com/slevin22/Blueteeth> the same day.
  GitHub forwards the old address (Roam-BT), which the 0.2.0 programs still use to look for
  updates. The forwarding stops if a new repository named Roam-BT is ever made under this
  account. (Old note: the repository kept its name until the owner renamed it; GitHub then
  redirects the old address).

Everything in "What kept the old name, and why" below still keeps `roamba`.

**Data.** The folders move as described in "Moving the data", from `RoamBT` (`roambt` on Linux),
or from `Roamba` if that's the only one. The note left in a folder that was copied but couldn't
be renamed is `MOVED-TO-BLUETEETH.txt`. The tray's sign-in entry and notification name move the
same way. The installer (same AppId) stops and removes the programs of both older names; the
`.deb` and `.rpm` replace both older packages.

## Roamba to Roam BT


On 2026-12-16 the owner renamed the project from **Roamba** (its name since 2026-12-15) to
**Roam BT**. "BT" stays an abbreviation: "Bluetooth" is never part of the product name (Bluetooth
SIG trademark rules), so it is "Roam BT", not "Roam Bluetooth". The brand is unchanged (the mark,
colours and style in `docs/brand/`); only the wordmark reads "Roam BT", with "Roam" in the brand
colour.

This page lists what changed, what deliberately kept the old name and why, and how data from
before the rename moves. `bt-roaming-plan.md` (the superseded first plan) and the history notes in
`HANDOFF.md` keep the names of their time.

## What changed

| What | Before | Now |
|---|---|---|
| Display name (window, tray, guide, node pages, installer, Start menu, packages) | Roamba | Roam BT |
| Crates and programs | `roamba-service`, `roamba-tray`, `roamba-fake-node`; libraries `roamba`, `roamba_tray` | `roambt-service`, `roambt-tray`, `roambt-fake-node`; `roambt`, `roambt_tray` |
| Firmware images and macros | `roamba_m4.uf2`, `roamba_pt.uf2`, `ROAMBA_*` | `roambt_m4.uf2`, `roambt_pt.uf2`, `ROAMBT_*` (version 0.11.17) |
| Firmware build folders | `~/.cache/roamba/firmware/<preset>` | `~/.cache/roambt/firmware/<preset>` (the old ones can be deleted) |
| Node USB strings | "Roamba", "Roamba node", "Roamba console", "Roamba tunnel" | "Roam BT", "Roam BT node", "Roam BT console", "Roam BT tunnel" |
| Node setup Wi-Fi network | `Roamba-setup-XXXX` | `RoamBT-setup-XXXX` |
| Windows data folders | `%ProgramData%\Roamba`, `%LOCALAPPDATA%\Roamba` | `%ProgramData%\RoamBT`, `%LOCALAPPDATA%\RoamBT` (moved, below) |
| Linux data folders | `~/.config/roamba`, `~/.local/share/roamba`, `/etc/roamba` | `~/.config/roambt`, `~/.local/share/roambt`, `/etc/roambt` (moved, below) |
| Installer | `Roamba-<version>-setup.exe`, Start menu "Roamba" | `RoamBT-<version>-setup.exe`, Start menu "Roam BT" (same AppId, so it upgrades the old install) |
| Tray sign-in entry | Run value "Roamba tray", `roamba-tray.desktop` | "Roam BT tray", `roambt-tray.desktop` (moved, below) |
| Tray notifications | app ID `Roamba.Tray` | `RoamBT.Tray`; the tray removes the old key (after 0.1.0) |
| Linux package and files | `roamba`, `roamba*.service`, `50-roamba-usbip.rules`, `70-roamba.rules` | `roambt`, `roambt*.service`, `50-roambt-usbip.rules`, `70-roambt.rules` |
| MQTT base topic default | `roamba` | `roambt`, for new setups only (below) |
| Window token header | `X-Roamba-Token` | `X-RoamBT-Token` (the old one is still accepted) |
| Phone session cookie | `__Host-roamba` | `__Host-roambt` (the old one is still accepted) |
| Pairings files | `Roamba pairings <date>.roamba` | `Roam BT pairings <date>.roambt` (`.roamba` files still import) |
| Daily log files | `roamba-<date>.log` | `roambt-<date>.log` (old ones are still pruned by age) |
| Repository | `slevin22/Roamba` | <https://github.com/slevin22/Roam-BT> (installer and package links) |

## What kept the old name, and why

These are protocol, file formats or identities other things already hold. Changing them would
break the nodes in the field (both run 0.11.16), keys and pairings already saved, other
computers, or Home Assistant. Each is commented where it is defined.

| Constant | Where | Why it stays |
|---|---|---|
| `roamba n2s`, `roamba s2n`, `roamba v2 n2s`, `roamba v2 s2n` | `firmware/src/net_kx.h`, `service/core/src/tunnel/net.rs` | Tunnel session-key labels (HKDF-style HMAC inputs). The node and service must derive the same keys. |
| `roamba discovery` | `firmware/src/beacon.h`, `service/core/src/discovery.rs` | Beacon key label; nodes only accept beacons keyed with it. |
| `roamba join v2 main`, `… joined`, `… m2j`, `… j2m` | `service/cluster/src/computers/join.rs` | Joining computers: a computer on an older version must derive the same keys. |
| `roamba-fw-sig-v1` | `firmware/src/fw_sign.h`, `service/core/src/signing.rs` | The signed message every firmware update carries; 0.11.16 nodes verify updates over it. |
| `roamba-release-v1` | `service/src/updates.rs` | First line of the signed release manifest; older versions check new manifests with it. |
| `RMBA`, `RMBB`, `RMBJ` | hello, beacon and join magics | Wire format (they never said "roamba" in full, but come from it). |
| `RoambaPF` | `service/src/web/backup.rs` | Pairings-file magic: files saved before the rename still import. |
| Flash TLV tags (`BRAD`, `RNET`, `RNDB`, `RWIF`, `RWAM`, `RMDV`, …) | firmware | Stored in the nodes' flash: changing them would lose Wi-Fi, keys and settings. Their mnemonics now read "Roam …". |
| USB VID:PID `1209:0002`, interface numbers, WinUSB GUID | firmware, `service/core/src/tunnel/link.rs` | What the service and Windows match the node on. The service never matches the USB strings, so those changed. |
| Settings keys in `config.toml` | service | Unchanged; a settings file from before the rename stays valid as it is. |
| Home Assistant object ids `roamba_hub_…`, `roamba_node_…`, `roamba_device_…` (so the `unique_id`s and discovery topics) | `service/src/mqtt/discovery.rs` (`OBJECT_PREFIX`) | Home Assistant knows the entities by them; new ids would duplicate every entity. Only display names changed ("Roam BT on GAMING-PC", manufacturer "Roam BT"). |
| MQTT client id `roamba-<12 hex>` | `service/src/mqtt/secrets.rs` (`CLIENT_ID_PREFIX`) | The broker knows this computer by it (ACLs, its session). It is derived from the id key (`mqtt-id.key`), also unchanged. |
| Firmware program names starting `roamba` | `service/core/src/firmware.rs` | Still accepted as node images (0.11.16 and older); new builds are `roambt_m4`. |

**MQTT base topic.** The default is `roambt` for a new setup. The settings file stores the base
topic, so a setup made before the rename keeps `base_topic = "roamba"` and keeps working (on the
owner's PC it does); nothing in Home Assistant changes. To move to `roambt/…`, change it in the
window's MQTT page; Home Assistant follows through discovery.

**Old Windows device names.** Windows keeps a node's name per serial number, so Device Manager may
go on showing "Roamba tunnel" for a node it has seen until the device is removed there. Cosmetic.

## Moving the data

The service does it at its first start, before anything reads or writes the folders
(`service/src/migrate.rs`, called first thing in `main`). The tray does its part at its start
(`tray/src/rename.rs`).

**Service, for each pair** (`%ProgramData%\Roamba` → `%ProgramData%\RoamBT` and
`%LOCALAPPDATA%\Roamba` → `%LOCALAPPDATA%\RoamBT` on Windows; `~/.config/roamba`,
`~/.local/share/roamba` and `/etc/roamba` to their `roambt` names on Linux):

Not the Windows service (after 0.9.4), nor the setup: only `blueteeth-service.exe` run as a program.
Data under the old names was never the service's own, and anybody can make a folder of such a name in
`%ProgramData%`.

1. Only the old folder exists: it is **renamed** to the new name.
2. If the rename fails (another volume, or a file held open by a program): it is **copied** to
   `<new>.partial-<pid>` beside the new place, **every file compared byte for byte**, and the copy
   renamed into place. The old folder is then renamed `Roamba.migrated` (or `.migrated-2`…); if
   that fails too, a `MOVED-TO-ROAM-BT.txt` in it says where the data went. **The old folder is
   never deleted.** Links in it are not followed or copied (the start-up check sets any aside
   anyway).
3. After a move, the private folders are made private again (`private_files::restrict_folder`:
   on Windows this user, SYSTEM and Administrators only; on Linux 0700): the data folder
   on Windows, the `signing` folder, and `secrets` on Linux. A copy would otherwise take the new
   parent's permissions. The usual start-up check of the data folder then runs as always.
4. **Both** folders exist: the new one is used and a warning logged. Nothing is merged.
5. If a folder can't be moved at all, nothing is changed (a partial copy is removed) and **the
   service doesn't start**, with an error saying which folder and why: starting with empty
   folders would make new keys that the nodes don't know. `/etc/roamba` is the exception (a
   user's service can't move it and doesn't use it): only a warning.
6. What moved is logged as paths and counts ("copied N files (B bytes)"), never file contents.

`~/.cache/roamba` (firmware build folders) is left alone; new builds go to `~/.cache/roambt`.

**Tray.** Before anything else it renames `%LOCALAPPDATA%\Roamba` (`~/.local/share/roamba`) to the
new name if only the old one exists. If it can't, it goes on using the old folder (token,
first-run file) until the service has moved it, so it never makes an empty new folder that would
stop the move. It moves its sign-in entry: an old "Roamba tray" Run value becomes "Roam BT tray"
(writing or removing the entry always removes the old value too); on Linux a user's
`roamba-tray.desktop` becomes `roambt-tray.desktop`, keeping whether it was on.

**Installer.** An upgrade over a Roamba install stops `roamba-tray.exe` and `roamba-service.exe`
as well, removes the old Run value, the old Start menu shortcuts and the old programs from the
install folder (an upgrade keeps that folder, `%LOCALAPPDATA%\Programs\Roamba`; new installs use
`…\RoamBT`). It never touches the data folders. The `.deb` replaces and conflicts with `roamba`;
the `.rpm` obsoletes it.

**Settings content** is unchanged by the move: the keys are the same, and values such as
`base_topic = "roamba"` are kept as they are.

## Update check

An empty `advanced.update_url` means Roam BT's own releases on GitHub, which only answer while the
repository is public (see `docs/releases.md`).

## Tests

- `service/src/migrate.rs`: rename, both exist, a failed rename (as a locked file) copying,
  checking and leaving `Roamba.migrated`, an old folder that can't be renamed getting the README,
  a copy that can't be put in place changing nothing, the private-folder calls after a move, and
  no file contents in the log lines.
- `tray/src/rename.rs`: the old folder used until it moves, then renamed; both exist.
- The old header, cookie, firmware image name and log file names are tested where they are
  accepted (`web/http/checks.rs`, `web/lan.rs`, `firmware.rs`, `web/logs.rs`). The tunnel, discovery and
  signing vectors pass unchanged, which shows the kept labels are byte-for-byte the same.
