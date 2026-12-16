# Opening the window from other devices — design question (2026-12-16)

Setting `network.lan_window` ("Open the window from other devices") is grayed out. Today the
window is served on 127.0.0.1:47800 only, and every API call needs the `X-Roamba-Token` from a
file only this PC's user can read, plus a matching `Origin`. That is what keeps other people on
the network from pairing devices, resetting settings or reading node details.

## What opening it to the LAN needs

1. **A sign-in for other devices.** A phone opens `http://<pc>:47800`, sees "Enter the code
   shown on the PC"; the PC's window (and a tray notification) shows a 6-digit code, valid 2
   minutes, 5 tries. A correct code gives that browser a session cookie (HttpOnly,
   SameSite=Strict, 30 days, revocable from Network → "Signed-in devices").
2. **Encryption.** Without it, anyone on the same Wi-Fi who can see the traffic can copy the
   session cookie and act as that phone. Options:
   - **a. HTTPS with a self-signed certificate** made on first use. Needs a TLS crate
     (`rustls` + `rcgen`), which is a new dependency for your OK. Phones show a certificate
     warning once.
   - **b. Plain HTTP, read-only.** Other devices can look (Home, players, battery, nodes) but
     can't change anything; changes stay on the PC. No new crate. A copied cookie only reads.
   - **c. Plain HTTP with full control.** Simplest, weakest: fine on a home network you trust,
     not on shared or guest Wi-Fi.
3. Off by default either way; the listener binds the LAN only while the setting is on.

Recommended: **b** now (no new crate, no write risk), **a** later if control from a phone is
wanted.
