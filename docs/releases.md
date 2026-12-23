# Releases and the update check

How Blueteeth learns that a newer version of itself exists. Code: `service/src/updates.rs`.

## What it does, and doesn't

- With **Settings → General → Check for new versions of Blueteeth** On (the default) the service
  fetches one small JSON file (the *release manifest*) about a minute after it starts and then
  once a day. The address is **Settings → Advanced → Update address**, or, while that's empty,
  Blueteeth's own releases on GitHub (`updates::DEFAULT_URL`).
- **If it can't be reached** (offline, GitHub down, the repository still private, no release with
  a manifest yet), nothing else is affected: it runs on its own thread, gives up after 30 s, and
  tries again after 1 hour, then 2, 4 and so on, up to a day. The log says so once for each
  reason, General says the last check didn't get through, and there's no notification.
- The address must be `https://`. The fetch uses the system's trusted certificates, refuses plain
  HTTP also after a redirect (at most 5), reads at most 64 KiB and gives up after 30 s.
- The manifest counts only when its signature is by a Blueteeth release key (below) and its version
  is newer than the running service. Then the window shows "Blueteeth X is available" on Home and
  the Firmware page, with a link to its release notes, and the tray icon shows a notification
  once per version (at every Notifications level but Off).
- **Nothing is downloaded, installed or run.** The manifest only says that a version exists.
  Updating stays a manual step (the installer).
- **GitHub releases.** Releases are published at <https://github.com/slevin22/Blueteeth/releases>.
  The latest one's manifest is at
  `https://github.com/slevin22/Blueteeth/releases/latest/download/release-manifest.json`. GitHub
  answers 404 for it while the repository is private, as the check sends no credentials.
  Version 0.2.0 asks at the repository's earlier address,
  `https://github.com/slevin22/Roam-BT/...`, which GitHub forwards here; later versions ask here.
- The result is in `GET /api/v1/state` as `update`:
  `{"on", "current", "available": {"version", "notes_url", "firmware_version"} | null, "checked", "error"}`.

## The manifest

```json
{
  "version": "0.2.0",
  "notes_url": "https://example.com/blueteeth/0.2.0",
  "service_sha256": "<64 hex digits: SHA-256 of the new blueteeth-service program>",
  "firmware_version": "0.11.15",
  "signature": "<128 hex digits>"
}
```

- `version` and `firmware_version`: `MAJOR.MINOR.PATCH`.
- `notes_url`: `https://`, no spaces or line breaks.
- `service_sha256`: recorded so a later installer can check what it downloads against a signed
  value; the check itself doesn't use it yet.
- Other fields are ignored (and not signed).

### What is signed

ECDSA P-256 with SHA-256, the signature as `r‖s` in hex, over this text (each line ending in
`\n`, the hash in lowercase; the first line has the project's old name and stays, see
`docs/rename.md`):

```text
roamba-release-v1
version=<version>
notes_url=<notes_url>
service_sha256=<service_sha256>
firmware_version=<firmware_version>
```

The tag keeps a release signature from ever passing as a firmware-image signature, although the
same key may sign both.

## Release keys

The release key pair (`firmware-signing.key`, `docs/ota.md` §9), apart from the slot key nodes'
updates are signed with, so a server's "New keys", "Leave the cluster" or "Lost or compromised"
never touches it. Up to version 0.5.0 they did: on the PC that signs releases, don't use those
before it is updated, and keep a copy of the key file. Only its public key counts, as:

- the public key the build embeds, `firmware/signing/firmware-signing.pub`, and
- this PC's own, `%ProgramData%\Blueteeth\signing\firmware-signing.pub`, if there is one (a
  developer's own builds).

## Signing a release

On the PC that holds the private key (made by `blueteeth-service --make-signing-key`):

1. Write the manifest without `signature` (or with an old one).
2. Run `blueteeth-service --sign-release-manifest <file>`. It checks the fields, signs, writes the
   file back with `signature` set and prints the key's fingerprint.
3. Upload the file to the Update address (for GitHub, attach it to the release as
   `release-manifest.json`).

A manifest edited after signing fails the check; sign it again.
