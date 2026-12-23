//! Private files: the service's data folder (`%ProgramData%\Blueteeth` on
//! Windows) and the files in it, written so that other local users can
//! neither read them nor plant files for the service to pick up.
//!
//! - [`protect_data_folder`], once at start-up (Windows): makes the folder
//!   readable and writable only by this user, SYSTEM and Administrators
//!   (`icacls`, by SID), resets everything inside to inherit that, then
//!   checks who owns each item. Anything owned by someone else, and any
//!   link (junction or symbolic link), was planted: it is moved aside
//!   (`<name>.untrusted-<random>`) and never read. If that can't be done it
//!   is remembered as untrusted, and reads and writes there are refused.
//!   The outcome is [`folder_protected`], which the window shows.
//! - [`write_private`]: writes through a new temporary file with a random
//!   name (`create_new`, so a planted file is never reused), synced, then
//!   renamed over the target; owner-only on Unix (0600).
//! - [`read`] and [`read_to_string`]: as `std::fs`, but refuse a file
//!   remembered as untrusted.
//!
//! No `unsafe` and no Windows crates: the system's own `icacls.exe`,
//! `whoami.exe` and `powershell.exe` do the Windows-only parts, started with
//! no console window and their arguments as separate items (no shell).

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use log::{error, warn};

// =============================================================================
// Constants
// =============================================================================

/// SYSTEM.
pub const SYSTEM_SID: &str = "S-1-5-18";

/// The Administrators group.
pub const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

/// The Users group (everyone signed in on this PC).
pub const USERS_SID: &str = "S-1-5-32-545";

/// Marks a name moved aside as untrusted; such items are never read again.
#[cfg_attr(not(windows), allow(dead_code))]
const UNTRUSTED_MARK: &str = ".untrusted-";

/// The owner check: prints `<owner SID>\t<full path>` for the folder in
/// `BLUETEETH_CHECK_DIR` and everything inside, not descending into links.
#[cfg(windows)]
const OWNER_SCRIPT: &str = r"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$sid = [Security.Principal.SecurityIdentifier]
function Show-BlueteethItem($item) {
  $owner = (Get-Acl -LiteralPath $item.FullName).GetOwner($sid).Value
  [Console]::Out.WriteLine($owner + [char]9 + $item.FullName)
  $link = $item.Attributes -band [IO.FileAttributes]::ReparsePoint
  if ($item.PSIsContainer -and -not $link) {
    Get-ChildItem -LiteralPath $item.FullName -Force | ForEach-Object { Show-BlueteethItem $_ }
  }
}
Show-BlueteethItem (Get-Item -LiteralPath $env:BLUETEETH_CHECK_DIR -Force)
";

/// Starts a process with no console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// =============================================================================
// State
// =============================================================================

/// Whether the data folder is protected; true until a check says not (and
/// on systems where there's nothing to check).
static PROTECTED: AtomicBool = AtomicBool::new(true);

/// Paths found untrusted that couldn't be moved aside.
static UNTRUSTED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn untrusted() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    UNTRUSTED.lock().unwrap_or_else(PoisonError::into_inner)
}

// =============================================================================
// Public API
// =============================================================================

/// Whether the data folder was protected at start-up: only this user,
/// SYSTEM and Administrators can use it, and nothing in it is owned by
/// anyone else. The window warns when it isn't.
#[must_use]
pub fn folder_protected() -> bool {
    PROTECTED.load(Ordering::Relaxed)
}

/// The data folder: `%ProgramData%\Blueteeth` on Windows; `None` elsewhere
/// (each file there is made owner-only as it's written).
#[must_use]
pub fn data_folder() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let base = std::env::var_os("ProgramData").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Blueteeth"))
}

/// Whether `path`, or a folder it is in, was found untrusted and couldn't
/// be moved aside.
#[must_use]
pub fn is_untrusted(path: &Path) -> bool {
    let set = untrusted();
    path.ancestors().any(|p| set.contains(p))
}

/// Makes a folder (and its parents); owner-only (0700) on Unix.
///
/// # Errors
/// Any I/O error.
pub fn create_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Writes `bytes` to `path` through a new temporary file beside it (random
/// name, never an existing file), synced, then renamed over `path`. The
/// temporary file is deleted if anything fails.
///
/// # Errors
/// Any I/O error; `PermissionDenied` if the folder is untrusted.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    write_via(path, bytes, &suffix)
}

/// Writes `bytes` to `path` only if nothing is there yet: never replaces a
/// file. Written as [`write_private`] does (a new temporary file, synced),
/// then linked into place, which fails if `path` appeared meanwhile.
///
/// # Errors
/// `AlreadyExists` if `path` exists; any other I/O error.
pub fn create_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists; not replaced", path.display()),
        ));
    }
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{suffix}.new"));
    let temporary = PathBuf::from(name);
    write_via(&temporary, bytes, &suffix)?;
    let linked = fs::hard_link(&temporary, path);
    let _ = fs::remove_file(&temporary);
    linked
}

/// Makes `dir` usable by this user (and SYSTEM and Administrators) only:
/// on Windows with `icacls`, by SID, as the data folder; on Unix the
/// folder is made owner-only (0700).
///
/// # Errors
/// Why it couldn't be done.
pub fn restrict_folder(dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let sid = windows::user_sid().ok_or("can't tell this user's SID (whoami)")?;
        // As the service (SYSTEM), what it moves in from a user's folder
        // (the signing key) becomes SYSTEM's too, or the owner check would
        // set it aside as planted.
        if crate::winservice::as_service() {
            windows::icacls(icacls_owner_args(dir))?;
        }
        windows::apply(dir, &sid)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Reads a file, refusing one found untrusted.
///
/// # Errors
/// Any I/O error; `PermissionDenied` if the file is untrusted.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    refuse_untrusted(path)?;
    fs::read(path)
}

/// Reads a text file, refusing one found untrusted.
///
/// # Errors
/// Any I/O error; `PermissionDenied` if the file is untrusted.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    refuse_untrusted(path)?;
    fs::read_to_string(path)
}

/// Moves a file that can't be used beside itself, as `<name>.bad` (`.bad-2`
/// and so on while those are taken), so what is written in its place next
/// doesn't replace it. Returns where it is now; `None` if there was none.
///
/// # Errors
/// Any I/O error; the file is then still in its place.
pub fn keep_aside(path: &Path) -> io::Result<Option<PathBuf>> {
    let aside = (1u32..)
        .map(|n| {
            let mut name = path.as_os_str().to_owned();
            name.push(if n == 1 {
                ".bad".to_owned()
            } else {
                format!(".bad-{n}")
            });
            PathBuf::from(name)
        })
        .find(|aside| fs::symlink_metadata(aside).is_err());
    let Some(aside) = aside else {
        return Err(io::ErrorKind::AlreadyExists.into());
    };
    match fs::rename(path, &aside) {
        Ok(()) => Ok(Some(aside)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The `icacls` arguments that reset `root` and everything in it to
/// inherited permissions only (dropping any added to single files).
#[must_use]
pub fn icacls_reset_args(root: &Path) -> Vec<OsString> {
    vec![
        root.as_os_str().to_owned(),
        "/reset".into(),
        "/T".into(),
        "/C".into(),
        "/Q".into(),
    ]
}

/// The `icacls` arguments that make `root` stop inheriting and give full
/// control, inherited by everything inside, to `user_sid`, SYSTEM and
/// Administrators only.
#[must_use]
pub fn icacls_protect_args(root: &Path, user_sid: &str) -> Vec<OsString> {
    let grant = |sid: &str| OsString::from(format!("*{sid}:(OI)(CI)F"));
    vec![
        root.as_os_str().to_owned(),
        "/inheritance:r".into(),
        "/grant:r".into(),
        grant(user_sid),
        grant(SYSTEM_SID),
        grant(ADMINISTRATORS_SID),
        "/Q".into(),
    ]
}

/// The `icacls` arguments that give `root` and everything in it to
/// SYSTEM, so no one else keeps the rights an owner has.
#[must_use]
pub fn icacls_owner_args(root: &Path) -> Vec<OsString> {
    vec![
        root.as_os_str().to_owned(),
        "/setowner".into(),
        format!("*{SYSTEM_SID}").into(),
        "/T".into(),
        "/C".into(),
        "/Q".into(),
    ]
}

/// The `icacls` arguments that make `root` stop inheriting and let SYSTEM
/// and Administrators change it and everyone signed in read it.
#[must_use]
pub fn icacls_readable_args(root: &Path) -> Vec<OsString> {
    let grant = |sid: &str, rights: &str| OsString::from(format!("*{sid}:(OI)(CI){rights}"));
    vec![
        root.as_os_str().to_owned(),
        "/inheritance:r".into(),
        "/grant:r".into(),
        grant(SYSTEM_SID, "F"),
        grant(ADMINISTRATORS_SID, "F"),
        grant(USERS_SID, "RX"),
        "/Q".into(),
    ]
}

/// Makes `dir` (created if needed) readable by everyone signed in on this
/// PC and changeable by SYSTEM and Administrators only: the Windows
/// service's window-token folder. Anything someone else put there first is
/// taken over (owner SYSTEM, permissions reset), so they can't keep a way to
/// change it. Elsewhere nothing changes.
///
/// # Errors
/// Why it couldn't be done.
pub fn readable_folder(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        windows::icacls(icacls_owner_args(dir))?;
        windows::icacls(icacls_reset_args(dir))?;
        windows::icacls(icacls_readable_args(dir))
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// The SID in `whoami /user /fo csv /nh` output (`"pc\name","S-1-5-…"`).
#[must_use]
pub fn parse_whoami(text: &str) -> Option<String> {
    let line = text.lines().find(|l| !l.trim().is_empty())?;
    let sid = line.rsplit(',').next()?.trim().trim_matches('"');
    valid_sid(sid).then(|| sid.to_owned())
}

/// `<SID>\t<path>` lines, as the owner check prints them.
#[must_use]
pub fn parse_owners(text: &str) -> Vec<(String, PathBuf)> {
    text.lines()
        .filter_map(|line| {
            let (sid, path) = line.trim_end_matches('\r').split_once('\t')?;
            valid_sid(sid).then(|| (sid.to_owned(), PathBuf::from(path)))
        })
        .collect()
}

/// Whether a file owned by `owner` can be trusted.
#[must_use]
pub fn trusted_owner(owner: &str, user_sid: &str) -> bool {
    owner == user_sid || owner == SYSTEM_SID || owner == ADMINISTRATORS_SID
}

/// Protects the data folder (Windows; see the module notes). Logs one line
/// on success, loud warnings otherwise; never fails start-up.
pub fn protect_data_folder() {
    #[cfg(windows)]
    if let Some(root) = data_folder() {
        let protected = windows::protect(&root);
        PROTECTED.store(protected, Ordering::Relaxed);
        if protected {
            log::info!(
                "data folder {}: only this user, SYSTEM and Administrators can use it",
                root.display()
            );
        } else {
            error!(
                "data folder {} ISN'T PROTECTED: other users of this PC may read Blueteeth's keys \
                 or plant files in it (see the warnings above)",
                root.display()
            );
        }
    }
}

/// Marks `path` untrusted, as the start-up check does for a file another
/// user owns (tests only).
#[cfg(test)]
pub(crate) fn tests_mark_untrusted(path: &Path) {
    untrusted().insert(path.to_owned());
}

// =============================================================================
// Helpers
// =============================================================================

fn valid_sid(sid: &str) -> bool {
    sid.strip_prefix("S-1-").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit() || b == b'-')
    })
}

fn refuse_untrusted(path: &Path) -> io::Result<()> {
    if is_untrusted(path) {
        warn!(
            "{} is owned by another user (or is in a folder that is): not used",
            path.display()
        );
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "owned by another user; not used",
        ));
    }
    Ok(())
}

/// [`write_private`] with the temporary file's suffix given.
fn write_via(path: &Path, bytes: &[u8], suffix: &str) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    if is_untrusted(dir) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is owned by another user; not written", dir.display()),
        ));
    }
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut temporary_name = OsString::from(".");
    temporary_name.push(name);
    temporary_name.push(format!(".{suffix}.tmp"));
    let temporary = dir.join(temporary_name);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            fs::rename(&temporary, path)
        });
    match written {
        Ok(()) => {
            untrusted().remove(path);
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&temporary);
            Err(e)
        }
    }
}

/// Moves an untrusted item aside, or remembers it as untrusted. Returns
/// whether it was moved.
#[cfg_attr(not(windows), allow(dead_code))]
fn set_aside(path: &Path, why: &str) -> bool {
    let mut random = [0u8; 4];
    let suffix: String = if getrandom::fill(&mut random).is_ok() {
        random.iter().map(|b| format!("{b:02x}")).collect()
    } else {
        "0".into()
    };
    let mut name = path.as_os_str().to_owned();
    name.push(format!("{UNTRUSTED_MARK}{suffix}"));
    let aside = PathBuf::from(name);
    match fs::rename(path, &aside) {
        Ok(()) => {
            warn!(
                "{} {why}: moved to {} and not used",
                path.display(),
                aside.display()
            );
            true
        }
        Err(e) => {
            error!(
                "{} {why}, and can't be moved aside ({e}): not used",
                path.display()
            );
            untrusted().insert(path.to_owned());
            false
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    use log::{error, warn};

    use super::{
        icacls_protect_args, icacls_reset_args, parse_owners, parse_whoami, set_aside,
        trusted_owner, untrusted, CREATE_NO_WINDOW, OWNER_SCRIPT, UNTRUSTED_MARK,
    };

    fn system32(name: &str) -> PathBuf {
        let root = std::env::var_os("SystemRoot")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root).join("System32").join(name)
    }

    fn run(mut command: Command) -> std::io::Result<Output> {
        command.creation_flags(CREATE_NO_WINDOW).output()
    }

    fn is_link(path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    }

    /// This user's SID.
    pub(super) fn user_sid() -> Option<String> {
        let mut command = Command::new(system32("whoami.exe"));
        command.args(["/user", "/fo", "csv", "/nh"]);
        let output = run(command).ok().filter(|o| o.status.success())?;
        parse_whoami(&String::from_utf8_lossy(&output.stdout))
    }

    pub(super) fn icacls(args: Vec<std::ffi::OsString>) -> Result<(), String> {
        let mut command = Command::new(system32("icacls.exe"));
        command.args(args);
        let output = run(command).map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            let text = String::from_utf8_lossy(&output.stdout);
            let text = text.trim();
            Err(format!("icacls failed ({}): {text}", output.status))
        }
    }

    /// Owners of `root` and everything in it.
    pub(super) fn owners(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
        let mut command = Command::new(system32("WindowsPowerShell\\v1.0\\powershell.exe"));
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                OWNER_SCRIPT,
            ])
            .env("BLUETEETH_CHECK_DIR", root);
        let output = run(command).map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "the owner check failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(parse_owners(&String::from_utf8_lossy(&output.stdout)))
    }

    /// Applies permissions to `root` for `sid` (see the module notes).
    pub(super) fn apply(root: &Path, sid: &str) -> Result<(), String> {
        // Reset first (everything inherits, extra entries go), then protect
        // the root: Windows passes its new entries on to everything inside.
        let reset = icacls(icacls_reset_args(root));
        icacls(icacls_protect_args(root, sid))?;
        reset
    }

    /// Protects `root`; whether it is protected.
    pub(super) fn protect(root: &Path) -> bool {
        if is_link(root) {
            error!("{} is a link, not a folder: not used", root.display());
            untrusted().insert(root.to_owned());
            return false;
        }
        if let Err(e) = std::fs::create_dir_all(root) {
            error!("can't make {}: {e}", root.display());
            return false;
        }
        let Some(sid) = user_sid() else {
            error!("can't tell this user's SID (whoami): the data folder can't be protected");
            return false;
        };
        let mut protected = true;
        if let Err(e) = apply(root, &sid) {
            warn!("can't protect {}: {e}", root.display());
            protected = false;
        }
        match owners(root) {
            Ok(items) => {
                if !items.iter().any(|(_, p)| p == root) {
                    warn!("the owner check didn't list {}", root.display());
                    protected = false;
                }
                // Parents come before what's in them; once a folder is moved
                // aside, what was in it is skipped.
                let mut moved: Vec<PathBuf> = Vec::new();
                for (owner, path) in items {
                    if moved.iter().any(|m| path.starts_with(m))
                        || path.to_string_lossy().contains(UNTRUSTED_MARK)
                    {
                        continue;
                    }
                    let why = if is_link(&path) {
                        "is a link"
                    } else if !trusted_owner(&owner, &sid) {
                        "is owned by another user"
                    } else {
                        continue;
                    };
                    if path == root {
                        error!("{} {why}: not used", root.display());
                        untrusted().insert(root.to_owned());
                        protected = false;
                    } else if set_aside(&path, why) {
                        moved.push(path);
                    } else {
                        protected = false;
                    }
                }
            }
            Err(e) => {
                warn!("can't check who owns the files in {}: {e}", root.display());
                protected = false;
            }
        }
        protected
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn temporary_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("blueteeth-private-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn files_are_written_through_a_new_temporary_file() {
        let dir = temporary_dir("write");
        let path = dir.join("node-AB.key");
        // An old-style fixed temporary name, planted: left alone.
        fs::write(dir.join("node-AB.new"), b"planted").unwrap();
        write_private(&path, b"one").unwrap();
        write_private(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read(dir.join("node-AB.new")).unwrap(), b"planted");
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "no temporary files left: {names:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_planted_temporary_file_is_never_reused() {
        let dir = temporary_dir("planted");
        let path = dir.join("config.toml");
        let planted = dir.join(".config.toml.abcd.tmp");
        fs::write(&planted, b"planted").unwrap();
        let e = write_via(&path, b"mine", "abcd").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&planted).unwrap(), b"planted", "not written");
        assert!(!path.exists());
        write_via(&path, b"mine", "ef01").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        assert!(!dir.join(".config.toml.ef01.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let dir = temporary_dir("fail");
        // The target is a folder, so the rename fails.
        let path = dir.join("target");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("inside"), b"x").unwrap();
        write_via(&path, b"mine", "0011").unwrap_err();
        assert!(!dir.join(".target.0011.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn untrusted_files_and_folders_are_refused() {
        let dir = temporary_dir("untrusted");
        let file = dir.join("bonds.bin");
        fs::write(&file, b"planted").unwrap();
        untrusted().insert(file.clone());
        assert!(is_untrusted(&file));
        assert_eq!(
            read(&file).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        // Replacing it makes it ours again.
        write_private(&file, b"mine").unwrap();
        assert!(!is_untrusted(&file));
        assert_eq!(read(&file).unwrap(), b"mine");

        let sub = dir.join("secrets");
        create_dir(&sub).unwrap();
        untrusted().insert(sub.clone());
        let inside = sub.join("node-AB.key");
        assert!(is_untrusted(&inside));
        assert_eq!(
            write_private(&inside, b"key").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!inside.exists());
        untrusted().remove(&sub);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_icacls_arguments_are_by_sid() {
        let root = Path::new(r"C:\ProgramData\Blueteeth");
        let sid = "S-1-5-21-1-2-3-1001";
        assert_eq!(
            icacls_protect_args(root, sid),
            [
                r"C:\ProgramData\Blueteeth",
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-21-1-2-3-1001:(OI)(CI)F",
                "*S-1-5-18:(OI)(CI)F",
                "*S-1-5-32-544:(OI)(CI)F",
                "/Q",
            ]
            .map(OsString::from)
        );
        assert_eq!(
            icacls_reset_args(root),
            [r"C:\ProgramData\Blueteeth", "/reset", "/T", "/C", "/Q"].map(OsString::from)
        );
    }

    #[test]
    fn whoami_and_owner_lines_are_read() {
        assert_eq!(
            parse_whoami("\"oak\\ana\",\"S-1-5-21-16-39-22-1103\"\r\n").as_deref(),
            Some("S-1-5-21-16-39-22-1103")
        );
        assert_eq!(parse_whoami("\"oak\\ana\",\"nobody\""), None);
        assert_eq!(parse_whoami(""), None);
        let owners = parse_owners(
            "S-1-5-21-1-1103\tC:\\ProgramData\\Blueteeth\r\nS-1-5-32-545\tC:\\ProgramData\\Blueteeth\\x y\r\nbad line\n",
        );
        assert_eq!(
            owners,
            vec![
                (
                    "S-1-5-21-1-1103".to_owned(),
                    PathBuf::from(r"C:\ProgramData\Blueteeth")
                ),
                (
                    "S-1-5-32-545".to_owned(),
                    PathBuf::from(r"C:\ProgramData\Blueteeth\x y")
                ),
            ]
        );
        assert!(trusted_owner("S-1-5-21-1-1103", "S-1-5-21-1-1103"));
        assert!(trusted_owner(SYSTEM_SID, "S-1-5-21-1-1103"));
        assert!(trusted_owner(ADMINISTRATORS_SID, "S-1-5-21-1-1103"));
        assert!(!trusted_owner("S-1-5-32-545", "S-1-5-21-1-1103"), "Users");
        assert!(!trusted_owner("S-1-5-21-1-1104", "S-1-5-21-1-1103"));
    }

    /// Applies the permissions to a temporary folder and checks them with
    /// `icacls` (Windows; starts `icacls`, `whoami` and PowerShell).
    #[cfg(windows)]
    #[test]
    #[ignore = "changes permissions of a temporary folder with icacls"]
    fn a_temporary_folder_is_protected() {
        let root = temporary_dir("acl");
        create_dir(&root.join("secrets")).unwrap();
        fs::write(root.join("secrets").join("node-AB.key"), [1; 32]).unwrap();
        fs::write(root.join("config.toml"), "").unwrap();
        // A planted junction is moved aside, not followed.
        let elsewhere = temporary_dir("acl-elsewhere");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("logs"))
            .arg(&elsewhere)
            .output()
            .unwrap()
            .status;
        assert!(status.success());
        assert!(windows::protect(&root), "protected");
        assert!(!root.join("logs").exists(), "the junction was moved aside");
        let aside: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("logs.untrusted-"))
            .collect();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert!(
            windows::protect(&root),
            "again: what's set aside stays aside"
        );
        let _ = fs::remove_dir(root.join(&aside[0]));
        let _ = fs::remove_dir_all(&elsewhere);
        for path in [
            root.clone(),
            root.join("secrets"),
            root.join("secrets").join("node-AB.key"),
        ] {
            let output = std::process::Command::new("icacls")
                .arg(&path)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout).to_string();
            assert!(!text.contains("BUILTIN\\Users"), "{text}");
            assert!(!text.contains("Everyone"), "{text}");
            assert!(text.contains("NT AUTHORITY\\SYSTEM"), "{text}");
        }
        // A file written afterwards inherits the protection.
        write_private(&root.join("secrets").join("bonds.bin"), b"x").unwrap();
        let output = std::process::Command::new("icacls")
            .arg(root.join("secrets").join("bonds.bin"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).to_string();
        assert!(!text.contains("BUILTIN\\Users"), "{text}");
        let _ = fs::remove_dir_all(&root);
    }
}
