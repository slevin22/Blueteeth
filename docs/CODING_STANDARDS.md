# Blueteeth coding standards

Version 0.1 (draft, awaiting the owner's OK), 2026-12-15

This file **adds to** the owner's general standards,
`3 Resources/Claude Standards/CODING_STANDARDS.md` (v1.3). That file applies in full.
This one covers what it leaves open for this project's languages (Rust and C), and the
few places where Rust or C convention has to win. Where the two conflict, this file wins,
as the general file's precedence rule says. Each deliberate override is marked
**Override**.

**Language choices for this project** (general §1 holds preferences only; these are the
owner's decisions): firmware is C, the service is Rust (plan §4). Build and helper
tooling stays within the project's own toolchain (CMake presets, Cargo), so it runs on
both Windows and Linux, rather than adding a scripting language. Anything outside these
choices is explained to the owner and asked about first.

---

## 1. Rules for both languages

### 1.1 Untrusted input

- **All data from the radio or from USB is untrusted.** That covers HID descriptors and
  reports, SDP records, tunnel frames, and USB/IP packets, even from our own nodes or
  localhost. Check every length field against both the buffer it describes and the
  protocol's maximum before reading or copying.
- A malformed packet is dropped and logged at `warn`. It never panics the service or
  hangs the firmware, and it never takes other devices down with it.

### 1.2 Secrets

- **Never log link keys, LTKs, IRKs, or the LE IR/ER root keys**, at any log level,
  including debug builds and HCI dumps we write ourselves. When a key has to be identified,
  log a short fingerprint (for example the first 4 bytes of its SHA-256), never the key.
- Key-carrying types do not implement `Debug`/`Display` with their contents (Rust: a
  manual `Debug` that prints `<redacted>`). In C, no `printf` format ever takes a key
  buffer.
- Bond exports for the M1 manual test are the one exception: they print to the serial
  console only when the owner runs `export`, and that command is removed or gated behind
  a build flag before M6.

### 1.3 Private details

- **Nothing about the owner's home or people goes into the repository**, its commit messages or
  its releases: names, e-mail addresses, Wi-Fi names, the home network's addresses, user folders,
  and real Bluetooth addresses and node serials. Docs, tests and the demo use example values:
  `192.168.1.x`, `C:\Users\you`, `owner@example.com`, `28:CD:C1:00:00:A1`, `2307530000006681`.
- `.githooks/check-private` refuses a commit, a commit message or a push that has any. Switch it
  on once per clone: `git config core.hooksPath .githooks`, then
  `.githooks/check-private learn`, which lists this PC's own details in `.git/` (never
  committed). Run `learn` again after adding a node or pairing a device.
- Never go around it with `--no-verify`. Release builds leave the build PC's folders out of the
  programs (`packaging/build-release.ps1`).

### 1.4 Protocol constants

- Every protocol number is a **named constant that cites its source**: spec name and
  section, or the file and line in the reference implementation when there is no spec
  (USB/IP's is the Linux kernel's `Documentation/usb/usbip_protocol.rst`).

  ```rust
  /// USB/IP `OP_REQ_IMPORT` (usbip_protocol.rst, "OP_REQ_IMPORT").
  pub const OP_REQ_IMPORT: u16 = 0x8003;
  ```

- Wire layouts are documented next to the code that encodes them, with byte offsets.
- Endianness is always explicit: USB/IP is big-endian; the tunnel protocol is
  little-endian (plan §4.3). Never cast a byte buffer to a struct pointer or rely on host
  byte order.

### 1.5 Section banners

General §5.3 applies. Both languages use the same banner shape:

```rust
// =============================================================================
// Constants
// =============================================================================
```

Order: file header comment, imports/includes, constants, types, helpers, core logic,
public API or entry point, then tests (Rust).

### 1.6 Formatters versus alignment

General §2.1 says alignment wins over formatter output. Formatters are still enforced in
CI (§4), so:

- **C:** `.clang-format` turns on `AlignConsecutiveAssignments`,
  `AlignConsecutiveDeclarations`, `AlignConsecutiveMacros`, `AlignConsecutiveBitFields`
  and `AlignTrailingComments`, so most alignment survives formatting. Fence what it can't
  handle with `// clang-format off` / `// clang-format on`.
- **Rust:** stable `rustfmt` has no alignment options. Put `#[rustfmt::skip]` on items
  whose value is their alignment: constant groups, lookup tables, descriptor byte arrays,
  and `match` tables that map codes to names. Everything else is left to `rustfmt`.
  Don't skip whole modules.

### 1.7 Tests

- Pure logic gets unit tests: wire encode/decode, descriptor builders, report
  translation, arbitration decisions, the tunnel framer.
- Every parser gets tests for truncated input, oversize length fields, and garbage.
- **Override (general §7, "tests live in `tests/`"):** Rust unit tests go in a
  `#[cfg(test)] mod tests` at the bottom of the file they test, as Rust convention
  expects (it is the only way to reach private items). Integration tests that use only the
  public API, such as the TCP enumeration client, go in `tests/` of their crate
  (`service/devices/tests/`). Firmware host
  tests go in `firmware/tests/`.

---

## 2. Rust (service)

### 2.1 Tooling

- `rustfmt` with default settings, plus §1.6.
- `cargo clippy --all-targets -- -D warnings`. Lints are only silenced with
  `#[allow(clippy::...)]` on the smallest item, plus a comment saying why.
- Pin the toolchain in `service/rust-toolchain.toml` and set `rust-version` in
  `Cargo.toml`.

- **The service is several crates** (docs/service-crates.md has diagrams), so that a change compiles only its own part and
  what is built on it. Each is built on those before it, and re-exports them, so
  `crate::tunnel` means the same everywhere:

  | Crate (`service/…`) | Has |
  |---|---|
  | `core` | The link to the nodes, keys, firmware images, private files, system helpers |
  | `devices` | Virtual USB devices, profiles, consoles, players |
  | `config` | `config.toml` and its rules: automations, rooms, looks, sign-in settings |
  | `cluster` | Joined computers, and what they share |
  | `service` itself | The window, MQTT, upgrades, the programs |

  New code goes in the lowest one it fits. Only `service/Cargo.toml` has Blueteeth's
  version, so a new version leaves `core`, `devices` and `config` as they were built.
  While working on one: `cargo test -p blueteeth-devices`. `cargo test` in `service/`
  tests all. What other crates' tests need of one is behind its `testing` feature.

### 2.2 Errors

- The libraries return **typed error enums**, one per module where they
  differ, deriving `thiserror::Error`. No `Box<dyn Error>` or `anyhow` in library APIs.
- Binaries may use `anyhow` in `main` to add context.
- **No `unwrap`/`expect`/`panic!`/indexing that can panic** outside tests and startup
  invariants. A startup `expect` gives a message that says what the invariant is. Use
  `get()`, `split_at_checked()` or `try_into()` on untrusted buffers.
- Enforced by `#![deny(clippy::unwrap_used, clippy::expect_used)]` in the library, with
  `#[allow]` in test modules.

### 2.3 Unsafe and platform code

- `#![forbid(unsafe_code)]` in every `lib.rs` (but `service/platform`) and binary.
- Platform code (uhid ioctls, Windows service control) lives in **backend modules behind
  `cfg`**: `backend/uhid.rs` (`#[cfg(target_os = "linux")]`) and so on, behind one
  shared trait. Only those modules may use `unsafe`. Because `forbid` cannot be relaxed
  further down, they live in a separate crate (`service/platform/`) that uses
  `#![deny(unsafe_code)]` and allows it per block.
- Every `unsafe` block has a `// SAFETY:` comment stating the invariant that makes it
  sound (`clippy::undocumented_unsafe_blocks` is on).
- No `cfg(target_os)` outside backend modules.

### 2.4 Names, docs and layout

- Standard Rust naming (RFC 430): `snake_case` items, `PascalCase` types,
  `SCREAMING_SNAKE_CASE` constants.
- `#![warn(missing_docs)]`: every public item has a `///` doc comment saying what it is
  for and, for fallible functions, an `# Errors` section.
- One responsibility per module (general §3); `main.rs` and `bin/*.rs` stay thin. Tests longer
  than about 400 lines go in a `tests.rs` of their own.

### 2.5 Dependencies

- Minimal and vetted: each new crate needs a reason in the commit body. Prefer crates
  that are widely used and maintained, with few transitive dependencies.
- Expected set: `nusb`, `thiserror`, `log` + a logger, a small HTTP server for the web
  UI (chosen at M6), and the Windows service / systemd glue. Anything else is discussed
  first.
- `Cargo.lock` is committed (this crate builds binaries).

### 2.6 Logging

- Use the `log` facade; levels mean what they say. Never `println!` outside the demo
  binaries' user-facing output.

---

## 3. C (firmware)

### 3.1 Tooling

- C11 with GNU extensions (`-std=gnu11`), because the Pico SDK needs them.
- `-Wall -Wextra -Werror` on our own sources only. The SDK, BTstack and TinyUSB are
  compiled with their own flags, since we can't fix their warnings.
- `.clang-format` at `firmware/.clang-format` (§1.6): 4-space indent, 100 columns,
  braces on the same line except for functions.

### 3.2 Names and files

- `snake_case` throughout. Every non-static symbol has its file's **module prefix**:
  `tunnel_`, `bonds_`, `identity_`, `console_`, `fallback_`.
- Anything file-local is `static`. Each `.c` file has a matching `.h` that declares only
  its public API.
- Constants and macros are `UPPER_SNAKE_CASE` with the module prefix
  (`TUNNEL_MAX_FRAME_LEN`). Prefer `enum` or `static const` to `#define` for numbers.

### 3.3 Memory and types

- Fixed-width integer types (`uint8_t`, `int16_t`, ...) everywhere a size matters;
  `size_t` for lengths and indices; `bool` from `<stdbool.h>`.
- **No `malloc`/`free` and no VLAs.** All storage is static, sized by named constants
  (`BLUETEETH_MAX_DEVICES = 5`).
- Byte order goes through explicit helpers (`rd_le16()`, `wr_le32()`, and so on).
  BTstack's `little_endian_read_16()` family is fine.
- `static_assert(sizeof(struct ...) == N, "...")` on every struct that matches a wire
  layout. Such structs are only ever filled field by field, never `memcpy`d onto a
  buffer.

### 3.4 Callbacks and timing

- **Never block in a BTstack or TinyUSB callback.** No sleeps, busy-waits, flash erases,
  or long loops. Record the event and do the work from the main loop, or a BTstack timer.
- Code that runs in interrupt context is marked as such in its doc comment.
- Flash writes (bond storage) go through BTstack's TLV only.

### 3.5 Host-testable modules

- Pure modules (tunnel framing, report translation helpers, bond record encoding) include
  no SDK headers, so they also compile with the host's `cc` for unit tests in
  `firmware/tests/`. Hardware access stays in separate modules.

---

## 4. CI and pre-commit checks

`packaging/check.ps1` runs the format and lint checks that the changed files need (tests only with
`-Tests`). Each of these must pass before a change is considered done:

| Check | Command |
|---|---|
| Rust format | `cargo fmt --check` |
| Rust lints | `cargo clippy --all-targets -- -D warnings` |
| Rust tests | `cargo test` (on Windows and Linux) |
| C format | `clang-format --dry-run --Werror` on `firmware/src` and `firmware/tests` |
| Firmware builds | CMake + Ninja for `pimoroni_pico_plus2_w_rp2350`, `pico2_w`, `pico_w` |
| Firmware host tests | Build and run `firmware/tests` with the host compiler |

CI itself (GitHub Actions or similar) is set up once the repository has a remote. Until
then the same commands run locally. Day-to-day builds cover the Pimoroni board and
Windows only; the other boards and Linux are built for releases or on request.

---

## 5. Repository practice

General §9 applies: Conventional Commits, no new branches unless asked. Scopes for this
project: `firmware`, `service`, `protocol`, `docs`, `tools`.

Each component (`firmware/`, `service/`) has a `README.md` with build and run steps, and
the repository root has one linking them (general §3).
