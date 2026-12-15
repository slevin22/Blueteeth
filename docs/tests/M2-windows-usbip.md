# M2 test: virtual USB devices on Windows (usbip-win2)

**What this proves (plan §7, M2):** that Windows accepts virtual USB devices served by our
own program over USB/IP. The rest of the design depends on it. No Pico is needed.

**Time:** about 20 minutes.

**Result (2026-12-15): PASS** on Windows 11 Pro 26H2 (build 26300.10251) with usbip-win2
0.9.8.1, run together with Claude. No test mode. The mouse circled, and attach and detach
worked 3 times. The Xbox 360 pad bound to `xusb22` ("Xbox 360 Controller for Windows"), and
XInput read the stick circling. Latency is still to be measured.

---

## Before you start

- The Rust toolchain is installed (`cargo --version` prints a version).
- You are signed in as a user who can approve an administrator (UAC) prompt.

---

## Part 1: install usbip-win2

1. Open <https://github.com/vadimgrn/usbip-win2/releases> and download the latest
   **x64 installer** (`USBip-<version>-x64.exe`). Note the version number.
2. Run it and accept the defaults. Approve the UAC prompt.
   - **Watch for:** any message about **test signing** or **Test Mode**, or a request to
     restart into test mode. If one appears, stop and report it: that is a fail for this test.
3. Reboot if the installer asks.
4. Check that Windows is *not* in test mode: the bottom-right corner of the desktop must
   **not** say "Test Mode".
5. Open a new PowerShell window and run:

   ```powershell
   usbip --version
   ```

   The 0.9.8.1 installer doesn't add it to PATH, so use the full path:
   `& "C:\Program Files\USBip\usbip.exe" --version`. The same applies to every `usbip`
   command below.

---

## Part 2: the circle mouse

1. In a PowerShell window, start the demo server:

   ```powershell
   cd "C:\Users\you\blueteeth\service"
   ```

   ```powershell
   cargo run --release --bin usbip-demo -- mouse
   ```

   It prints `attach with: usbip attach -r 127.0.0.1 -b 1-1` and keeps running. If a
   Windows Firewall prompt appears, choose **Cancel**: the server only listens on
   127.0.0.1, so it needs no firewall rule.
2. In a **second** PowerShell window, list what the server offers:

   ```powershell
   usbip list -r 127.0.0.1
   ```

   Expected: one device, `1-1`, `1209:0001`.
3. Attach it (no administrator rights needed with 0.9.8.1):

   ```powershell
   usbip attach -r 127.0.0.1 -b 1-1
   ```

4. **Expected:** within a couple of seconds the mouse pointer starts moving in a circle,
   about 400 pixels across, once every 2 seconds. Your real mouse still works too.
5. Open **Device Manager**, then **Mice and other pointing devices**. A new "HID-compliant
   mouse" appears. Take a screenshot.
6. Detach it:

   ```powershell
   usbip port
   ```

   ```powershell
   usbip detach -p <the port number shown>
   ```

   The circling stops. The server window logs `1-1: detached`.
7. Repeat steps 3 and 6 two more times, to check attach and detach work repeatedly.
8. Stop the server with **Ctrl+C**.

---

## Part 3 (stretch goal): the Xbox 360 controller

1. Start the server in Xbox 360 mode:

   ```powershell
   cargo run --release --bin usbip-demo -- x360
   ```

2. Attach it as in Part 2, step 3.
3. Open the game controller panel (press **Win+R**, type `joy.cpl`, press Enter).
   - **Expected:** a controller named "Controller" or "Xbox 360 Controller for Windows".
     Open its **Properties**: the left stick (X/Y axis cross) moves in a circle.
4. In Device Manager, check where it appears: under **Xbox 360 Peripherals** means
   Windows' `xusb22` driver bound to it, which is the goal. Take a screenshot.
5. Leave it attached for 30 seconds, then copy all the server window's output into a text
   file. Lines starting `Xbox 360 OUT` show what Windows sent (LED and rumble commands),
   and lines saying `unhandled control request` show requests we don't answer yet.
6. Detach and stop the server.

---

## What to report back

1. usbip-win2 version, and whether anything mentioned test signing or Test Mode.
2. Part 2: did the pointer circle? Did attach and detach work all three times? Any errors
   in either window (copy them exactly). Device Manager screenshot.
3. Part 3: did `joy.cpl` show the controller, and did the stick move? Which Device Manager
   category was it in? Screenshot, plus the server log text file.
4. Your Windows version: press **Win+R**, type `winver`, press Enter, and report the
   first two lines.

**Not measured yet:** latency. A later version of the demo will measure it; this run
only checks that the path works.
