# Releases and the update check

How Blueteeth learns that a newer version of itself exists (`service/src/updates.rs`), and installs
it when asked from the window (`service/src/upgrade/`).

## What it does, and doesn't

- With **Settings → Updates → Check for new versions of Blueteeth** On (the default) the service
  fetches one small JSON file (the *release manifest*) about a minute after it starts and then
  once a day. The address is **Settings → Updates → Update address**, or, while that's empty,
  Blueteeth's own releases on GitHub (`updates::DEFAULT_URL`).
- **If it can't be reached** (offline, GitHub down, the repository still private, no release with
  a manifest yet), nothing else is affected: it runs on its own thread, gives up after 30 s, and
  tries again after 1 hour, then 2, 4 and so on, up to a day. The log says so once for each
  reason, General says the last check didn't get through, and there's no notification.
- The address must be `https://`. The fetch uses the system's trusted certificates, refuses plain
  HTTP also after a redirect (at most 5), reads at most 64 KiB and gives up after 30 s.
- The manifest counts only when its signature is by a Blueteeth release key (below) and its version
  is newer than the running service. Then the window shows "Blueteeth X is available" on Home and
  Nodes → Set up and update, with a link to its release notes, and the tray icon shows a notification
  once per version (at every Notifications level but Off).
- **The check itself installs nothing.** It only says that a version exists. Installing it takes
  somebody's press of a button in the window (below), or the installer by hand.
- **GitHub releases.** Releases are published at <https://github.com/slevin22/Blueteeth/releases>.
  The latest one's manifest is at
  `https://github.com/slevin22/Blueteeth/releases/latest/download/release-manifest.json`. GitHub
  answers 404 for it while the repository is private, as the check sends no credentials.
  Version 0.2.0 asks at the repository's earlier address,
  `https://github.com/slevin22/Roam-BT/...`, which GitHub forwards here; later versions ask here.
- The result is in `GET /api/v1/state` as `update`:
  `{"on", "current", "available": {"version", "notes_url", "firmware_version"} | null, "checked", "error", "upgrade"}`;
  `upgrade` is below.

## The dev channel

Settings → Updates → **Channel** (`general.update_channel`, owner, 2026-12-29): **Releases** (the default)
or **Dev (nightly)**, test builds with the newest changes. It says where to look while the Update address
is empty (`updates::DEV_URL`); an address of one's own goes before it. Like the rest of General it can
be set for the whole cluster or for one server. "Upgrade all servers" has each server look at its own channel.

- **Versions**: `0.9.7-dev.12` is newer than 0.9.6 and every earlier dev build, and older than 0.9.7.
  The Dev channel looks at the dev build and at the newest release, and offers the newer one (owner, 2027-01-02): a server
  on it takes 0.9.7 when that is out, then goes on to the next dev build (`0.9.8-dev.N`), still on the Dev channel. If one
  of the two can't be read, the other counts only if it's newer than what runs: otherwise the check failed.
  Builds up to 1.0.1-dev.9 only look at the dev build.
- **No way back by itself**: nothing older is ever installed, so a server set back to Releases keeps its dev
  build until a newer release is out. To go back sooner, install the release by hand. 0.9.6 and older can't read
  the settings of 0.9.7: they put the file aside and start with the defaults. 0.9.7 can't read
  those of a later version either, once a console's node has changes of its own (`console_own`).
- **Only from a version that has the setting**: 0.9.6 and older don't take a dev build's manifest, so the first
  one is installed by hand.
- **The dev key** (owner, 2026-12-29): dev builds are signed with a key of their own, so that publishing one needs no
  administrator. The checks and installers are the releases'. A server takes that key's signature only for a version
  `…-dev.N`, and only while it looks at the dev channel's own address; not while it's on Releases or has an Update
  address of its own. The release key's counts everywhere, as before.
  - **What it risks:** whoever has the dev key and can put files on this GitHub repository can install anything, with full
    system rights, on every server that is on the Dev channel and upgraded. The key is a file that whatever runs as the
    owner's user can read.
  - On Linux the part that runs as root takes a dev build signed so whichever channel is chosen: only the service, which
    it doesn't trust, could tell it. Somebody would need the dev key and to have broken into the service.
  - Builds before 0.9.7-dev.42 don't know the key: they need one signed with the release key first (`-ReleaseKey`).
- **Firmware**: nodes go by the firmware's own version, so a change to it needs a new one there too.

`packaging/publish-dev.ps1` builds the last commit on GitHub's main as the next dev version (N is the number of
commits since the last release), signs it with the dev key (`%USERPROFILE%\.config\blueteeth\dev-channel.key`), and
puts it on GitHub in place of the one before: one pre-release, tagged `dev`, which "latest release" never is.
`-ReleaseKey`, run as an administrator, signs with the release key instead; `-NoPublish` only builds. Nothing runs it by itself.

- The Linux packages compile beside the Windows programs and the firmware, and take the firmware when it's ready
  (`test-release.sh --wait-firmware`).
- Dev builds are compiled without the last optimization across all crates (LTO), which releases have, so they build
  sooner: a dev build isn't quite the program a release of the same source is. Their crates are kept apart from the
  releases' (`target-dev`, and the volumes `blueteeth-target-dev-*`).
- `-Quick Windows`, `Linux` or `Firmware`, off unless given, builds only that part for a quick test and publishes nothing.

In package versions the hyphen is `~` (`0.9.7~dev.12-1`),
which sorts before the release; file names keep the hyphen.

## Upgrading from the window

Settings → Updates, under the check (owner, 2026-12-24): **Check now and upgrade** for this server
and, in a cluster, **Check now and upgrade all servers**, which includes the clients
([clustering.md](clustering.md), "Upgrading every server"). Both ask first, and say that controllers
drop for a moment while a server restarts.

1. `POST /api/v1/upgrade`, for administrators only like every such change, says "go" and nothing
   else: its body is ignored. A version, an address, a file or a command can't be asked for.
2. The service fetches the manifest from the Update address **now, also while the daily check is
   Off**, and verifies it. The same version or an older one ends it: "Up to date".
3. It takes this system's installer from the manifest's signed part (below) and downloads it from
   **the manifest's own folder**, over HTTPS with the check's rules, never more than the signed
   size and for at most 30 minutes, into a folder only the service can enter. Size and SHA-256 must
   be the signed ones.
4. The system installs it ([packaging.md](packaging.md), "Upgrading from the window"): on Windows
   the setup, silently; on Linux a unit that runs as root and checks everything again for itself.
5. The service restarts as the new version and says how it went. `upgrade.json` beside the settings
   keeps that over the restart. The window comes back by itself.

- The state has `update.upgrade`: `why_not` (why this server can't, else null), `one`
  (`{"id", "state", "from", "version", "percent", "error", "at"}`; states `checking`, `up_to_date`,
  `downloading`, `installing`, `done`, `failed`) and `all` (the last round of every server started
  here). A result is shown for a day.
- **It can't** where Blueteeth wasn't installed with its setup or package, isn't run as the system's
  service, or the system is updated as a whole (rpm-ostree). The window says which.
- **While the repository on GitHub is private**, GitHub answers 404 for everything in it, and the
  window says that releases may not be public yet and to install by hand.
- **Trusted for installing**: the public key built in, and on Linux also
  `/etc/blueteeth/release-key.pub`, for an administrator's own builds. That file counts only as a
  regular file of root's that nobody else can write, in such a folder. A PC's own release key, which
  the daily check also takes, does *not* count: on Linux the service's user could replace it.
- A release's older, still newer-than-installed manifest is accepted (there is no "newest" to compare
  with offline): whoever controls the Update address can hold a server back, never take it back.

## The manifest

```json
{
  "version": "0.2.0",
  "notes_url": "https://example.com/blueteeth/0.2.0",
  "service_sha256": "<64 hex digits: SHA-256 of the new blueteeth-service program>",
  "firmware_version": "0.11.15",
  "signature": "<128 hex digits>",
  "installers": {
    "windows_x64": {"file": "Blueteeth-0.2.0-setup.exe", "size": 31000000, "sha256": "<64 hex digits>"},
    "rpm_x86_64": {"file": "blueteeth-0.2.0-1.fc45.x86_64.rpm", "size": 12000000, "sha256": "<64 hex digits>"},
    "deb_amd64": {"file": "blueteeth_0.2.0-1_amd64.deb", "size": 12000000, "sha256": "<64 hex digits>"}
  },
  "installers_signature": "<128 hex digits>"
}
```

- `version` and `firmware_version`: `MAJOR.MINOR.PATCH`; `version` may be a dev build's, `0.9.7-dev.12`.
- `notes_url`: `https://`, no spaces or line breaks.
- `service_sha256`: a record of the program; nothing uses it.
- `installers`: each system's installer. File names are letters, digits, `.`, `_` and `-` only; sizes
  at most 512 MB. Versions up to 0.7.0 ignore this and `installers_signature`. A manifest without
  them (0.7.0's), or without this system, still says that a version exists, but the window can't
  install it. A system this version doesn't know is ignored (but signed with the rest).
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

`installers_signature` is the same over a text of its own, one line for each installer in
alphabetical order of its system. The version is in it, so one release's installers can't be passed
off as another's. The first text must never change: versions up to 0.7.0 check it.

```text
blueteeth-installers-v1
version=<version>
<system>=<file> <size> <sha256>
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

**The dev key** is made with `blueteeth-service --make-dev-key FILE`, which prints its public key:
that goes into `firmware/signing/dev-channel.pub`, which the build embeds. If it's lost or stolen,
make another, put its public key there, and publish a build signed with the release key.

## Signing a release

On the PC that holds the private key (made by `blueteeth-service --make-signing-key`):

1. Take the `release-manifest.json` draft `build-release.ps1` made and check its `notes_url`: it is
   filled in as `https://github.com/slevin22/Blueteeth/releases/tag/v<version>`.
2. Run, with every installer of the release:

   ```text
   blueteeth-service --sign-release-manifest release-manifest.json Blueteeth-<v>-setup.exe blueteeth-<v>-1.<dist>.x86_64.rpm blueteeth_<v>-1_amd64.deb
   ```

   It knows each installer's system by its name, which must have the manifest's version, puts its
   size and SHA-256 in the manifest, checks the fields, signs both texts, writes the file back and
   prints the key's fingerprint and the installers. It says which systems have none.
   **Use the new build's own program** (`stage\blueteeth-service.exe`), not an installed 0.7.0 or
   older: that one would drop the installers without a word.
3. Upload the manifest *and those same files, under those names,* to one folder at the Update address
   (for GitHub: attach them all to the release, the manifest as `release-manifest.json`).

Before signing, compare every installer's size and SHA-256 with the built one: a package copied while
it was still being written got signed and published once (0.8.0's `.deb`, replaced within minutes).

A manifest edited after signing fails the check, and so does an installer built again; sign again.
