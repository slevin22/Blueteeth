# Blueteeth tray icon

A small program that puts a Blueteeth icon in the Windows notification area. It shows
whether the service is running and what is connected, and opens the service's local
web page, which is where everything else happens (plan §4.2).

It is separate from the service because a Windows service runs with no desktop and
can't show an icon itself. It starts at sign-in (its own menu turns that on or off) and
only reads the service's status; quitting it leaves the service running.

## Build and run

Windows, from this folder:

```powershell
$env:CARGO_TARGET_DIR = "$env:USERPROFILE\.cache\blueteeth\tray-target"
cargo run -- --demo
```

| Option | Does |
|---|---|
| `--demo` | Shows made-up status, labelled "(demo data)", instead of asking the service |
| `--port N` | The service's port on 127.0.0.1 (default 47800) |

Debug builds keep a console window for logs (`RUST_LOG=debug`); release builds have none.
Checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.

## What it shows

**Icon.** Each state has its own shape, so it reads without colour, and the tooltip
says it in words.

| State | Icon |
|---|---|
| Devices connected | Cyan ring with a solid centre |
| Running, nothing connected | Grey ring |
| Checking (just started) | Faint grey ring |
| Service not running, or no node connected | Red ring with a gap at the top right |

**Left or right click** shows the menu. **Double click** opens the Blueteeth window, the
same as the menu's "Open Blueteeth":

```text
Blueteeth: 2 devices connected
──────────
Devices  ▸   Xbox Wireless Controller: connected through Node A, plays on DESK-PC…
             TH80 keyboard: asleep
Nodes    ▸   Node A: connected, 2 devices
             Node B: offline
──────────
Open Blueteeth
Add device…
──────────
✓ Disable playing on this PC
✓ Start tray icon at sign-in
Quit tray icon
```

When the service isn't answering, the same items stay in the same places, greyed out,
with the reason: "Open Blueteeth (service not running)". On a client of a cluster, **Add device…**
is greyed out too (devices are added on a server). One missed answer changes nothing; the second in a
row does. A double click while the service isn't running, and a start, stop or sign-in change that
fails, say so in a notification.

**Steal device.** In a cluster, a click on a device that plays on another computer asks, in a pop-up,
whether to play it on this one. **Yes** sets its "Plays on" to this computer, until somebody changes
it. A notification says it moved, or why it didn't. On a client it can't be clicked: clients change
nothing. On Linux the pop-up is `zenity`'s or `kdialog`'s, or else a notification with a button. For a
button that does this without the menu, see
[quick switching](../docs/quick-switching.md).

**One icon.** On Linux only one tray runs per signed-in user. Opening Blueteeth from the app
menu (`--open`) also shows the icon when there is none, such as after "Quit tray icon" or
just after installing.

## Status API (draft)

The tray asks `GET http://127.0.0.1:47800/api/v1/status` every 2 seconds and treats
no answer within 1 second as "not running". The service implements this with its web
page (M6); until then the tray shows "the service isn't running" unless run with
`--demo`. Unknown fields are ignored, so the service can add more.

```json
{
  "nodes": [
    { "serial": "2307530000006681", "name": "Node A", "plugged_in": true }
  ],
  "devices": [
    { "address": "28:CD:C1:00:00:A1", "name": "Xbox Wireless Controller",
      "node": "2307530000006681", "plays_on": "DESK-PC", "can_steal": true },
    { "address": "28:CD:C1:00:00:A2", "name": "TH80 keyboard",
      "node": null, "plays_on": null, "can_steal": false }
  ]
}
```

`devices[].node` is the serial of the node the device is connected through, or `null`
when it is asleep. `role` (optional) is `"client"` on a client of a cluster. `plays_on` names the other computer it plays on (`null`: this one), and
`can_steal` says whether `POST /api/v1/devices/<address>/play-here` would bring it here. In a
cluster the lists hold every server's nodes and devices. The menu's **Add device…** opens the same page at `#/add`.

## Settings it follows

With each status poll the tray reads `GET /api/v1/settings` and acts on the window's
General settings (see `docs/gui-plan.md` §5.7):

| Setting | What the tray does |
|---|---|
| Start at sign-in | Adds or removes its sign-in entry (its own menu item does the same) |
| Open the window when it starts | Once per start, when the service first answers; "first run" uses `%LOCALAPPDATA%\Blueteeth\tray-first-run-done` |
| Window opens in | Open Blueteeth, Add device… and double click use Edge `--app`, or the default browser |
| Notifications | Windows toasts for changes between polls (`src/notify.rs`); a new version is told once, and noted in `tray-told-version` beside the first-run file; while on, it also reads `GET /api/v1/state` |

Toasts are shown through Windows PowerShell (part of Windows), so the tray needs no extra
crate and no unsafe code. The text reaches PowerShell in environment variables, never in
the script. The first toast registers the name "Blueteeth" under
`HKCU\Software\Classes\AppUserModelId\Blueteeth.Tray`, which Windows needs before it shows
toasts from a program that isn't installed from the Store.

## Not done yet

- Only one copy should run at a time; starting it twice shows two icons.
- Colours are the dark-theme tokens. They read on the dark taskbar (Windows 11's
  default); a light taskbar would want the light tokens.
