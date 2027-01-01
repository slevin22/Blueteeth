# Opening the window from other devices — built (2026-12-16), option a

Setting `network.lan_window` ("Open this window from other devices on the network", Network page)
is **built** with option a below: HTTPS with a self-signed certificate, a sign-in code, and session
cookies. Off by default; nothing listens on the network while it is off. The owner chose option a
and approved the crates (`rustls`, `rcgen`) on 2026-12-16.

## As built

**Listener** (`service/src/web/lan_tls.rs`). While the setting is on, HTTPS on `0.0.0.0`, port
**47801** (the window's port + 1). Never plain HTTP on the network; `127.0.0.1:47800` is unchanged.
A thread checks the setting once a second (on: listens within a second; off: the port, every open
connection and every live event stream close). TLS is rustls 0.23 with the **aws-lc-rs** provider
(TLS 1.2/1.3, post-quantum key exchange preferred); rustls deprecates its `ring` provider. A small
front terminates TLS and hands the HTTP/1.1 inside to `service/src/web/front.rs`, the strict reader
the local server on `127.0.0.1` uses too (no HTTP server crate; tiny_http was dropped, as it had no
time limits), then each request goes to the same handler as the local server's. Limits: 24 connections,
12 of them from one address, and 16 from addresses no signed-in device was last seen at, so strangers
can't keep the others out; live event streams 2 per signed-in device and 8 for all other devices
together (apart from the PC's own 8, so they can't keep the PC's window out); only
addresses that [may connect](network-access.md), by default the PC's own subnets, and loopback are
answered, others are closed unread; the TLS handshake and request head within 15 s (16 KiB, 64 headers); a body within 30 s and
only with `Content-Length` (no chunked uploads); idle keep-alive connections close after 30 s.

**Certificate** (`service/src/web/lan_cert.rs`). Made by `rcgen` on first use: ECDSA P-256,
valid 800 days, SANs this PC's name (`name`, `name.local`; the part before the first dot) and its LAN IPv4 addresses. Kept in
`%ProgramData%\Blueteeth\secrets\lan-window-cert.json` (written with `write_private`). Every 30 s
the listener looks at the addresses; if one appears that the certificate doesn't name (or the
certificate is within 30 days of its end, while running too), a new one is made, and phones warn
again once. The
Network page shows its SHA-256 fingerprint to compare with the phone's warning page.

**Sign-in** (`service/src/web/lan.rs`). A browser on the network without a session sees "Enter
the code shown on the PC". On the PC, or in a browser already signed in as an admin (from 0.6.2),
Network → Remote access → "Sign in another device" shows a 6-digit code
(`POST /api/v1/lan/code`; only that answer holds it): valid 2 minutes, single use,
void after 5 wrong tries. Each address may try 10 codes per 10 minutes (right or wrong), then
gets 429. 30 failed tries from all addresses within 10 minutes pause signing in for 10 minutes,
except for an address a signed-in device was last seen at: strangers can't lock it out, and only its
own tries count there. From 0.6.3 a code works at every server of the cluster: a server that doesn't show the
typed code asks the others at once (`/api/v1/lan/code-check`, over the servers' own links, never
from a client), and the one that shows it uses it up, or counts the wrong try. The session is at
the server the code was typed at. A right code (`POST /api/v1/lan/sign-in`) sets `__Host-blueteeth` = a random 256-bit id
(`Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age` 30 days). Only its SHA-256 is kept, in
`secrets\lan-sessions.json`, with a summary of the browser ("Safari on iPhone"; never the full
user agent), its address and last-seen time (written at most every 5 minutes). Sessions end 30
days after sign-in (not renewed), on "Sign out" in the bar beside the pages (under More on a phone;
only browsers signed in over the network have it), or on Remove under Network → Remote access →
"Signed-in devices" (its live page is cut off within a second). The tray shows "A device signed
in to Blueteeth" when a new session appears, unless its notifications are off.

**Checks on the network** (`Window::screen_lan`, before the body is read):

- `Host` must be one of the certificate's names on port 47801 (stops DNS rebinding);
- `Origin`, if sent, must be `https://<that host>:47801`, and is required for anything but `GET`;
- the API needs the session cookie; the window token is **not** accepted on the network, and
  the page there never has one (`api.js` sends the cookie over HTTPS, nothing over HTTP);
- the same CSP and security headers as locally.

**Only on this PC** (403 "Only on this PC", and disabled with that hint in the page): pairings
export and import, reset, flashing boards (Pico and ESP32), the `advanced` and `mqtt` settings
(they name the firmware file this PC signs, and where the MQTT password goes), join codes and adding or removing computers, signing
keys (any API path with "signing" or "key" in it), and adapters.

**Saved files.** Diagnostics are answered as text and saved by the browser as a download (an
admin's; until 0.9.4 any signed-in device's). The pairings file holds keys, so it is never downloaded: the service writes
it on the PC, in the `exports` folder of its data folder (beside `config.toml`), and says the path.

**What each account may do:** `lan.role` in the state is `admin`, `operator` or `read_only` for a browser on the
network. On the PC itself it is `limited` for an account that isn't an administrator's
([packaging.md](packaging.md)), and isn't there for an administrator. Only an admin gets the log, its
files, diagnostics, the `access`, `mqtt`, `network` and `advanced` settings, and the addresses of
servers and nodes with the nodes' network names; Radio is an operator's too. The keys held on a keyboard (the Test page) are an admin's only. That holds
across servers: one asks another for them at `…/diagnose/keys`, for an admin only, and gets `…/diagnose` without them.

API paths the module doesn't know are refused on the network too, so a route added later stays
local until it is listed (`lan::lan_allowed`).

## Trying it from a phone

1. On the PC: Network → Remote access → "Open this window from other devices" → On. The page then
   shows the addresses (`https://<pc-name>:47801`, `https://<ip>:47801`) and the fingerprint.
2. Windows Firewall: the installer's rule covers this port ([packaging.md](packaging.md)). Without
   the installer, the service needs an inbound rule for TCP 47801 on the Private profile (Windows
   asks the first time the service listens as a normal program). As administrator:
   `netsh advfirewall firewall add rule name="Blueteeth window (HTTPS)" dir=in action=allow protocol=TCP localport=47801 profile=private`
3. On the phone, open the address. The browser warns the connection isn't private; open the
   certificate's details, check the SHA-256 fingerprint matches the PC's, then go on.
4. On the PC: Network → Remote access → "Show a sign-in code"; type it on the phone.

A server without a desktop does steps 1, 3 and 4 from a terminal: `blueteeth-setup phone-access on`,
then `blueteeth-setup sign-in-code` ([headless.md](headless.md)).

## Residual risks

- The first visit trusts whatever certificate the phone is shown; comparing the fingerprint is
  the only protection against someone on the network intercepting that first visit.
- A phone that is signed in can do everything except the local-only actions above, for 30
  days: losing the phone means removing it, on the PC or in another admin's browser. As an admin's
  phone can sign others in too, look at the whole list then, not only at the phone.
- A 6-digit code: with 5 tries per code and 10 tries per address per 10 minutes, guessing is
  1 in 200,000 per code, and only while the owner has one open.
- Session cookies are sent only over HTTPS to this host, so they can't be read off the network,
  but anyone who can use the phone's browser can use the session.

## The options that were considered

1. **A sign-in for other devices** (as built above).
2. **Encryption.** Options were: **a. HTTPS with a self-signed certificate** (built);
   **b. plain HTTP, read-only**; **c. plain HTTP with full control**. b was the earlier
   recommendation (no new crate); a was chosen for control from a phone.
3. Off by default either way; the listener binds the LAN only while the setting is on.
