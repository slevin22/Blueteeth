//! The part of an upgrade that runs as root on Linux ([`super`]):
//! `blueteeth-service --install-upgrade`, run by `blueteeth-upgrade.service`.
//!
//! The service that starts it has no privileges, and it may have been broken
//! into. So nothing it says is taken as true: this takes no arguments, reads
//! the manifest and the package from one fixed folder, and checks the
//! signatures, the version, the size and the hash itself, on its own copy in
//! a folder only root can enter. What a broken service can still do is have
//! a newer Blueteeth that the release key signed installed, or a newer dev
//! build that the dev key did: which channel is chosen is the service's to say,
//! so it isn't asked here.
//!
//! The service's files are read by a process of the service's user, so a
//! link planted there leads to nothing that user couldn't read anyway.

// =============================================================================
// Imports
// =============================================================================

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::system::{self, Outcome, LINUX_FOLDER, PACKAGE_FILE, RESULT};
use super::{now, MANIFEST_FILE};
use crate::attach_driver::linux_tool;
use crate::updates::{self, Installer, Manifest, DEB, RPM, VERSION};

// =============================================================================
// Constants
// =============================================================================

/// Root's own folder for the copy (`CacheDirectory=` in the unit).
const CACHE: &str = "/var/cache/blueteeth-upgrade";
/// The service's user.
const USER: &str = "blueteeth";
/// The largest manifest read.
const MAX_MANIFEST: u64 = 64 * 1024;
/// Lets dnf (4 and 5) install a package file without a signature. Packages
/// from repositories are checked as the system has it set.
const UNSIGNED_FILE: &str = "--setopt=localpkg_gpgcheck=0";
/// The longest reason passed on to the window, characters.
const MAX_REASON: usize = 400;

// =============================================================================
// Public API
// =============================================================================

/// Installs the upgrade the service left, if it is one, and writes how it
/// went to [`RESULT`].
///
/// # Errors
/// Why nothing was installed, a sentence.
pub fn run() -> Result<(), String> {
    if fs::metadata("/proc/self").map_or(1, |m| m.uid()) != 0 {
        return Err(
            "--install-upgrade is for blueteeth-upgrade.service, which runs as root".into(),
        );
    }
    let result = upgrade();
    let outcome = Outcome {
        at: now(),
        error: result.as_ref().err().cloned(),
    };
    if let Err(e) = write_outcome(&outcome) {
        log::warn!("can't write {RESULT}: {e}");
    }
    result
}

// =============================================================================
// Helpers
// =============================================================================

fn upgrade() -> Result<(), String> {
    let cache = Path::new(CACHE);
    let own = fs::symlink_metadata(cache)
        .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o077 == 0);
    if !own {
        return Err(format!("{CACHE} isn't a folder only root can enter"));
    }
    let kind = system::package_kind().ok_or("Blueteeth isn't installed from a package here")?;
    let installed = installed_version(kind)?;

    let mut text = Vec::new();
    copy_from_service(MANIFEST_FILE, &mut text, MAX_MANIFEST)?;
    let text = String::from_utf8(text).map_err(|_| "The release's description isn't text")?;
    let keys = updates::keys_for(&text, &system::install_keys(), updates::dev_key());
    let (manifest, installer) = decide(&text, &keys, kind, &[VERSION, &installed])?;

    let extension = if kind == RPM { "rpm" } else { "deb" };
    let copy = cache.join(format!("blueteeth.{extension}"));
    let done = take_copy(&copy, &installer).and_then(|()| {
        check_package(kind, &copy, &manifest.version)?;
        log::info!("installing Blueteeth {} over {installed}", manifest.version);
        install(kind, &copy)
    });
    if let Err(e) = fs::remove_file(&copy) {
        log::debug!("can't delete {}: {e}", copy.display());
    }
    done?;
    let is = installed_version(kind)?;
    if is != manifest.version {
        return Err(format!(
            "The package was installed, but Blueteeth is {is}, not {}",
            manifest.version
        ));
    }
    log::info!("Blueteeth {is} is installed");
    Ok(())
}

/// The manifest in `text` and its installer of `kind`, if it is signed by
/// `keys` and newer than every one of `have`.
fn decide(
    text: &str,
    keys: &[[u8; 65]],
    kind: &str,
    have: &[&str],
) -> Result<(Manifest, Installer), String> {
    let cant = |e| format!("The release can't be trusted: {e}");
    let manifest = updates::verify(text, keys).map_err(cant)?;
    updates::verify_installers(&manifest, keys).map_err(cant)?;
    for version in have {
        if !updates::newer(&manifest.version, version) {
            return Err(format!(
                "Blueteeth {} isn't newer than {version}, which is here",
                manifest.version
            ));
        }
    }
    let installer = manifest
        .installers
        .get(kind)
        .cloned()
        .ok_or("The release has no package for this system")?;
    Ok((manifest, installer))
}

/// Copies the service's package to `copy` and checks the copy.
fn take_copy(copy: &Path, installer: &Installer) -> Result<(), String> {
    match fs::remove_file(copy) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(format!("Can't replace {}: {e}", copy.display()))
        }
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(copy)
        .map_err(|e| format!("Can't write {}: {e}", copy.display()))?;
    let found = copy_from_service(PACKAGE_FILE, &mut file, installer.size)?;
    file.sync_all()
        .map_err(|e| format!("Can't write {}: {e}", copy.display()))?;
    updates::check_copy(&found, installer)
}

/// Copies the file `name` in the service's folder to `to`, read by a process
/// of the service's user, at most `max` bytes. Answers its size and SHA-256.
fn copy_from_service(name: &str, to: &mut dyn Write, max: u64) -> Result<(u64, String), String> {
    let (uid, gid) = service_ids()?;
    let file = PathBuf::from(LINUX_FOLDER).join(name);
    let why = |e: io::Error| format!("Can't read {name} from the service: {e}");
    let mut child = Command::new("/usr/bin/cat")
        .arg(&file)
        .env_clear()
        .current_dir("/")
        .uid(uid)
        .gid(gid)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(why)?;
    let copied = match child.stdout.as_mut() {
        Some(out) => updates::copy_hashed(out, to, max),
        None => Err(io::Error::other("nothing to read")),
    };
    if copied.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(why)?;
    let copied = copied.map_err(why)?;
    if !status.success() {
        return Err(format!("Can't read {name} from the service"));
    }
    Ok(copied)
}

/// The service user's ids, never root's.
fn service_ids() -> Result<(u32, u32), String> {
    let id = |which: &str| {
        said("id", &[which, USER])?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|id| *id != 0)
            .ok_or_else(|| format!("The user {USER} isn't as it should be"))
    };
    Ok((id("-u")?, id("-g")?))
}

fn installed_version(kind: &str) -> Result<String, String> {
    let version = if kind == RPM {
        said("rpm", &["-q", "--qf", "%{VERSION}", USER])?
    } else {
        said("dpkg-query", &["-W", "-f", "${Version}", USER])?
    };
    Ok(upstream(&version))
}

/// A package's version as Blueteeth says it, without the packaging revision:
/// `0.8.0` of `0.8.0-1`, `0.8.0-dev.3` of `0.8.0~dev.3-1` (to packages, `~`
/// is what comes before the finished version).
fn upstream(version: &str) -> String {
    let version = version.trim();
    let version = version.split_once('-').map_or(version, |(v, _)| v);
    version.replacen('~', "-", 1)
}

/// Whether the package says it is Blueteeth `version` for this kind of PC.
fn check_package(kind: &str, file: &Path, version: &str) -> Result<(), String> {
    let path = file.to_string_lossy();
    let says = if kind == RPM {
        let format = "%{NAME} %{VERSION} %{ARCH}";
        said("rpm", &["-qp", "--nosignature", "--qf", format, &path])?
    } else {
        let format = "${Package} ${Version} ${Architecture}";
        said(
            "dpkg-deb",
            &["-W", &format!("--showformat={format}"), &path],
        )?
    };
    let arch = if kind == RPM { "x86_64" } else { "amd64" };
    let mut words = says.split_whitespace();
    let ok = words.next() == Some(USER)
        && words.next().map(upstream).as_deref() == Some(version)
        && words.next() == Some(arch);
    if ok {
        Ok(())
    } else {
        Err(format!("The package isn't Blueteeth {version} for {arch}"))
    }
}

/// Hands the checked copy to the system's package manager.
fn install(kind: &str, file: &Path) -> Result<(), String> {
    let path = file.to_string_lossy();
    if kind == DEB {
        let args = [
            "-y",
            "--no-install-recommends",
            "-o",
            "DPkg::Lock::Timeout=300",
            "-o",
            "Dpkg::Options::=--force-confdef",
            "-o",
            "Dpkg::Options::=--force-confold",
            "install",
            &path,
        ];
        return said("apt-get", &args).map(|_| ());
    }
    // Its hash is under the release's signature, so rpm's own signature
    // (there is none) isn't needed. By itself if nothing else is needed, so
    // that no repository has to be reached; else with dnf, which checks the
    // signatures of what it fetches, and only not that of the file it is given.
    if said("rpm", &["-U", "--test", "--nosignature", &path]).is_ok() {
        return said("rpm", &["-U", "--nosignature", &path]).map(|_| ());
    }
    said("dnf", &["-y", UNSIGNED_FILE, "install", &path]).map(|_| ())
}

/// What `program` prints, run without questions.
fn said(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(linux_tool(program))
        .args(args)
        // What it starts in turn (dpkg, the packages' own scripts).
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("NEEDRESTART_SUSPEND", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Can't run {program}: {e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let errors = String::from_utf8_lossy(&output.stderr);
    log::warn!("{program} ended with {}: {}", output.status, errors.trim());
    Err(format!("{program} failed: {}", reason(&errors)))
}

/// The last lines of `errors`, short enough for the window.
fn reason(errors: &str) -> String {
    let lines: Vec<&str> = errors
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let last = lines.get(lines.len().saturating_sub(3)..).unwrap_or(&[]);
    let text = last.join("; ");
    if text.is_empty() {
        return "it didn't say why".into();
    }
    text.chars().take(MAX_REASON).collect()
}

fn write_outcome(outcome: &Outcome) -> io::Result<()> {
    let text = serde_json::to_vec(outcome)?;
    let new = format!("{RESULT}.new");
    let mut file = File::create(&new)?;
    file.write_all(&text)?;
    file.set_permissions(Permissions::from_mode(0o644))?;
    fs::rename(&new, RESULT)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::signing::SigningKey;
    use serde_json::json;

    fn signed(version: &str, key: &SigningKey) -> String {
        let text = json!({
            "version": version,
            "notes_url": "https://updates.example/notes",
            "service_sha256": "ab".repeat(32),
            "firmware_version": "0.14.0",
            "installers": {RPM: {"file": "a.rpm", "size": 3, "sha256": "ab".repeat(32)}},
        });
        serde_json::to_string(&updates::sign_manifest(&text.to_string(), key).unwrap()).unwrap()
    }

    #[test]
    fn root_only_takes_a_newer_release_with_a_trusted_signature() {
        let key = SigningKey::from_bytes(&[0x61; 32]).unwrap();
        let other = SigningKey::from_bytes(&[0x62; 32]).unwrap();
        let keys = [key.public()];
        let new = signed("2.0.0", &key);
        let (manifest, installer) = decide(&new, &keys, RPM, &["1.0.0", "1.9.9"]).unwrap();
        assert_eq!(
            (manifest.version.as_str(), installer.file.as_str()),
            ("2.0.0", "a.rpm")
        );
        let refused =
            |text: &str, kind: &str, have: &[&str]| decide(text, &keys, kind, have).unwrap_err();
        // Older than, or the same as, either the program or the package.
        assert!(refused(&new, RPM, &["1.0.0", "2.0.0"]).contains("isn't newer"));
        assert!(refused(&new, RPM, &["3.0.0", "1.0.0"]).contains("isn't newer"));
        assert!(refused(&new, DEB, &["1.0.0"]).contains("no package"));
        assert!(refused(&signed("2.0.0", &other), RPM, &["1.0.0"]).contains("trusted"));
        let swapped = new.replace("a.rpm", "b.rpm");
        assert!(refused(&swapped, RPM, &["1.0.0"]).contains("trusted"));
        assert!(refused("", RPM, &["1.0.0"]).contains("trusted"));
    }

    #[test]
    fn versions_and_reasons_are_read_plainly() {
        assert_eq!(upstream("0.8.0-1\n"), "0.8.0");
        assert_eq!(upstream("0.8.0"), "0.8.0");
        assert_eq!(upstream("0.8.0~dev.3-1"), "0.8.0-dev.3");
        assert_eq!(reason("a\n\n b \nc\nd\n"), "b; c; d");
        assert_eq!(reason(""), "it didn't say why");
        assert_eq!(reason(&"x".repeat(1000)).len(), MAX_REASON);
    }

    #[test]
    fn only_root_gets_anywhere() {
        // The tests don't run as root, except in a build container.
        if fs::metadata("/proc/self").unwrap().uid() != 0 {
            assert!(run().unwrap_err().contains("root"));
        }
    }
}
