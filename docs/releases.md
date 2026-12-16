# Releases and the update check

How Roam BT learns that a newer version of itself exists. Code: `service/src/updates.rs`.

## What it does, and doesn't

- With **Settings → General → Check for new versions of Roam BT** On (the default) and
  **Settings → Advanced → Update address** set, the service fetches one small JSON file (the
  *release manifest*) from that address about a minute after it starts and then once a day
  (an hour after a failed try).
- The address must be `https://`. The fetch uses the system's trusted certificates, refuses plain
  HTTP also after a redirect (at most 3), reads at most 64 KiB and gives up after 30 s.
- The manifest counts only when its signature is by a Roam BT release key (below) and its version
  is newer than the running service. Then the window shows "Roam BT X is available" on Home and
  the Firmware page, with a link to its release notes, and the tray icon shows a notification
  once per version (at every Notifications level but Off).
- **Nothing is downloaded, installed or run.** The manifest only says that a version exists.
  Updating stays a manual step (the installer).
- The Update address is empty by default, so no Roam BT makes network requests for updates
  unless someone sets one.
- **GitHub releases.** Releases are published at <https://github.com/slevin22/Roam-BT/releases>.
  The address of the latest release's manifest is
  `https://github.com/slevin22/Roam-BT/releases/latest/download/release-manifest.json`, but it
  only works while the repository is **public**: GitHub refuses anonymous downloads from a
  private repository, and the check sends no credentials, so with a private repository it fails
  (the window shows the error). Until the repository is public, leave the Update address empty,
  or upload the signed manifest somewhere public over `https://` and use that address. That is
  also why it isn't the default.
- The result is in `GET /api/v1/state` as `update`:
  `{"on", "current", "available": {"version", "notes_url", "firmware_version"} | null, "checked", "error"}`.

## The manifest

```json
{
  "version": "0.2.0",
  "notes_url": "https://example.com/roambt/0.2.0",
  "service_sha256": "<64 hex digits: SHA-256 of the new roambt-service program>",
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

The tag keeps a release signature from ever passing as a firmware-image signature, although both
use the same key.

## Release keys

The same key pair as node firmware updates (`docs/ota.md`):

- the public key the build embeds, `firmware/signing/firmware-signing.pub`, and
- this PC's own, `%LOCALAPPDATA%\RoamBT\signing\firmware-signing.pub`, if there is one (a
  developer's own builds).

## Signing a release

On the PC that holds the private key (made by `roambt-service --make-signing-key`):

1. Write the manifest without `signature` (or with an old one).
2. Run `roambt-service --sign-release-manifest <file>`. It checks the fields, signs, writes the
   file back with `signature` set and prints the key's fingerprint.
3. Upload the file to the Update address (for GitHub, attach it to the release as
   `release-manifest.json`).

A manifest edited after signing fails the check; sign it again.
