//! Private files: the service's data folder (`%ProgramData%\Blueteeth` on
//! Windows) and the files in it, written so that other local users can
//! neither read them nor plant files for the service to pick up.
//!
//! - [`protect_data_folder`], once at start-up (Windows): makes the folder
//!   readable and writable only by this user, SYSTEM and Administrators,
//!   checks who owns each item inside, and has each inherit that. Anything
//!   owned by someone else, and any link (junction or symbolic link), was
//!   planted: it is moved aside (`<name>.untrusted-<random>`) and never
//!   read, nor are its permissions changed or a link followed. The folder
//!   itself too: anybody may make one in `%ProgramData%` before Blueteeth is
//!   installed, so one that isn't ours is moved aside whole and a new one
//!   made. What can't be moved is remembered as untrusted, and reads and
//!   writes there are refused. The outcome is [`folder_protected`], which
//!   the window shows.
//! - [`prepare_for_service`]: the same, run by the setup before the service
//!   first starts.
//! - [`write_private`]: writes through a new temporary file with a random
//!   name (`create_new`, so a planted file is never reused), synced, then
//!   renamed over the target; owner-only on Unix (0600).
//! - [`read`] and [`read_to_string`]: as `std::fs`, but refuse a file
//!   remembered as untrusted.
//!
//! No `unsafe` and no Windows crates: the system's own `whoami.exe` and
//! `powershell.exe` do the Windows-only parts, started with no console window
//! and what they work on in the environment, never in the script. Not
//! `icacls /T`: it follows junctions, and would change the permissions of
//! whatever folder a planted one leads to.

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

/// Secures the folder in `BLUETEETH_CHECK_DIR` and everything inside, by SID:
/// full control for `BLUETEETH_CHECK_FULL`, reading for `BLUETEETH_CHECK_READ`,
/// nobody else. Only what is owned by one of `BLUETEETH_CHECK_OWNERS` and isn't
/// a link is changed or looked into; the rest is printed as
/// `<finding>\t<path>` ([`Finding`]), and `done` at the end.
///
/// - A missing folder is made with its permissions from the start. Made first
///   and closed after, it could be filled, or turned into a junction, in
///   between.
/// - The folder is closed before what is in it is looked at, so nothing can
///   be planted behind the check.
/// - A file with a second name (a hard link) keeps its permissions: they are
///   the other name's too.
///
/// Windows PowerShell with .NET alone: its modules may not load when started
/// from another PowerShell. No double quotes: it is passed as an argument.
#[cfg(windows)]
const SECURE_SCRIPT: &str = r"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$sid = [Security.Principal.SecurityIdentifier]
$owners = $env:BLUETEETH_CHECK_OWNERS -split ','
function Show-Finding($what, $path) { [Console]::Out.WriteLine($what + [char]9 + $path) }
function Get-Fault($item) {
  if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -and
      (($item -is [IO.DirectoryInfo]) -or $item.LinkType)) { return 'link' }
  try { $owner = $item.GetAccessControl('Owner').GetOwner($sid).Value } catch { return 'unreadable' }
  if ($owners -notcontains $owner) { return 'owner' }
}
function Reset-Item($item) {
  if ($item.LinkType) { return }
  $now = $item.GetAccessControl('Access')
  if (-not $now.AreAccessRulesProtected -and $now.GetAccessRules($true, $false, $sid).Count -eq 0) { return }
  if ($item -is [IO.DirectoryInfo]) { $new = New-Object Security.AccessControl.DirectorySecurity }
  else { $new = New-Object Security.AccessControl.FileSecurity }
  $new.SetAccessRuleProtection($false, $false)
  $item.SetAccessControl($new)
}
function Protect-Inside($folder) {
  foreach ($item in $folder.GetFileSystemInfos()) {
    if ($item.Name.Contains('.untrusted-')) { continue }
    try {
      $fault = Get-Fault $item
      if (-not $fault) {
        Reset-Item $item
        if ($item -is [IO.DirectoryInfo]) { Protect-Inside $item }
      }
    } catch { $fault = 'failed' }
    if ($fault) {
      $item.Refresh()
      if ($item.Exists) { Show-Finding $fault $item.FullName }
    }
  }
}
$path = $env:BLUETEETH_CHECK_DIR
$access = New-Object Security.AccessControl.DirectorySecurity
$access.SetAccessRuleProtection($true, $false)
function Add-Access($sids, $rights) {
  foreach ($one in ($sids -split ',' | Where-Object { $_ })) {
    $access.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule(
      (New-Object Security.Principal.SecurityIdentifier $one), $rights,
      'ContainerInherit, ObjectInherit', 'None', 'Allow')))
  }
}
Add-Access $env:BLUETEETH_CHECK_FULL 'FullControl'
Add-Access $env:BLUETEETH_CHECK_READ 'ReadAndExecute'
$root = New-Object IO.DirectoryInfo $path
if (-not $root.Exists -and -not [IO.File]::Exists($path)) {
  $made = New-Object Security.AccessControl.DirectorySecurity
  $made.SetSecurityDescriptorSddlForm($access.GetSecurityDescriptorSddlForm('Access'), 'Access')
  $me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
  $admins = New-Object Security.Principal.SecurityIdentifier 'S-1-5-32-544'
  if ($me.IsInRole($admins)) { $made.SetOwner($admins) }
  [void][IO.Directory]::CreateDirectory($path, $made)
  $root.Refresh()
}
if ($root.Exists) { $fault = Get-Fault $root } else { $fault = 'file' }
if ($fault) { Show-Finding $fault $path }
else {
  $root.SetAccessControl($access)
  Protect-Inside $root
}
Show-Finding 'done' $path
";

/// How often a folder of somebody else's is moved aside before giving up on
/// whoever keeps making it again.
#[cfg(windows)]
const ROOT_TRIES: usize = 5;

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

/// Makes `dir` (created if needed) usable by this user (and SYSTEM and
/// Administrators) only: on Windows as the data folder, moving aside what
/// others put there; on Unix the folder is made owner-only (0700).
///
/// # Errors
/// Why it couldn't be done.
pub fn restrict_folder(dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let sid = windows::user_sid().ok_or("can't tell this user's SID (whoami)")?;
        windows::secure(dir, &[&sid, SYSTEM_SID, ADMINISTRATORS_SID], &[]).map(|_| ())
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

/// Makes `dir` (created if needed) readable by everyone signed in on this
/// PC and changeable by SYSTEM and Administrators only: the Windows
/// service's window-token folder. What someone else put there first, the
/// folder itself included, is moved aside, so they can't keep a way to
/// change it. Elsewhere it is only created.
///
/// # Errors
/// Why it couldn't be done.
pub fn readable_folder(dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::secure(dir, &[SYSTEM_SID, ADMINISTRATORS_SID], &[USERS_SID]).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        fs::create_dir_all(dir).map_err(|e| e.to_string())
    }
}

/// Makes `dir` (created if needed) changeable by SYSTEM, Administrators and
/// the account `sid` (else this program's own) only, moving aside what
/// others put there; owner-only (0700) on Unix.
///
/// # Errors
/// Why it couldn't be done.
pub fn folder_for(dir: &Path, sid: Option<&str>) -> Result<(), String> {
    #[cfg(windows)]
    {
        let sid = match sid.filter(|sid| valid_sid(sid)) {
            Some(sid) => sid.to_owned(),
            None => windows::user_sid().ok_or("can't tell this user's SID (whoami)")?,
        };
        windows::secure(dir, &[&sid, SYSTEM_SID, ADMINISTRATORS_SID], &[]).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let _ = sid;
        create_dir(dir).map_err(|e| e.to_string())
    }
}

/// Makes the data folder ready for the Windows service, as the setup does
/// before it first starts: SYSTEM's and Administrators' only. Not even the
/// administrator's own account is trusted, as programs run by it without
/// approval could have made the folder. Whether one was there and was moved
/// aside whole, so nothing from before is left.
///
/// # Errors
/// Why it couldn't be done, or that this isn't Windows.
pub fn prepare_for_service() -> Result<bool, String> {
    #[cfg(windows)]
    {
        let root = data_folder().ok_or("%ProgramData% isn't set")?;
        windows::secure(&root, &[SYSTEM_SID, ADMINISTRATORS_SID], &[])
    }
    #[cfg(not(windows))]
    {
        Err("this is for the Windows setup".to_owned())
    }
}

/// The SID in `whoami /user /fo csv /nh` output (`"pc\name","S-1-5-…"`).
#[must_use]
pub fn parse_whoami(text: &str) -> Option<String> {
    let line = text.lines().find(|l| !l.trim().is_empty())?;
    let sid = line.rsplit(',').next()?.trim().trim_matches('"');
    valid_sid(sid).then(|| sid.to_owned())
}

/// What the check of a folder found about one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finding {
    /// Planted, and why it is taken to be: to be moved aside.
    Planted(&'static str),
    /// Its permissions couldn't be read or changed.
    Failed,
    /// The check got to its end.
    Done,
}

/// `<finding>\t<path>` lines, as the check prints them.
#[must_use]
pub fn parse_findings(text: &str) -> Vec<(Finding, PathBuf)> {
    text.lines()
        .filter_map(|line| {
            let (what, path) = line.trim_end_matches('\r').split_once('\t')?;
            let finding = match what {
                "link" => Finding::Planted("is a link"),
                "owner" => Finding::Planted("is owned by another user"),
                "unreadable" => Finding::Planted("doesn't say who owns it"),
                "file" => Finding::Planted("isn't a folder"),
                "failed" => Finding::Failed,
                "done" => Finding::Done,
                _ => return None,
            };
            Some((finding, PathBuf::from(path)))
        })
        .collect()
}

/// Protects the data folder (Windows; see the module notes). Logs one line
/// on success, loud warnings otherwise; never fails start-up.
pub fn protect_data_folder() {
    #[cfg(windows)]
    if let Some(root) = data_folder() {
        let protected = match restrict_folder(&root) {
            Ok(()) => true,
            Err(e) => {
                warn!("can't protect {}: {e}", root.display());
                false
            }
        };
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
            rename_over(&temporary, path)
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

/// Renames `from` over `to`. Windows refuses while another program, such as a
/// virus scanner, has `to` open, which it does for a moment after each write: so
/// there it's tried again for up to 150 ms.
fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    for wait in [10, 20, 40, 80] {
        match fs::rename(from, to) {
            Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(wait));
            }
            done => return done,
        }
    }
    fs::rename(from, to)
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

/// The system's own PowerShell, to run `script`: no double quotes in it, and
/// what it works on goes in the environment.
#[cfg(windows)]
pub fn powershell(script: &str) -> std::process::Command {
    windows::powershell(script)
}

#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    use log::warn;

    use super::{
        parse_findings, parse_whoami, set_aside, untrusted, Finding, ROOT_TRIES, SECURE_SCRIPT,
    };
    use crate::wake::CREATE_NO_WINDOW;

    fn system32(name: &str) -> PathBuf {
        let root = std::env::var_os("SystemRoot")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root).join("System32").join(name)
    }

    fn run(mut command: Command) -> std::io::Result<Output> {
        command.creation_flags(CREATE_NO_WINDOW).output()
    }

    /// This user's SID.
    pub(super) fn user_sid() -> Option<String> {
        let mut command = Command::new(system32("whoami.exe"));
        command.args(["/user", "/fo", "csv", "/nh"]);
        let output = run(command).ok().filter(|o| o.status.success())?;
        parse_whoami(&String::from_utf8_lossy(&output.stdout))
    }

    /// Windows PowerShell, to run `script` with no console window.
    pub(super) fn powershell(script: &str) -> Command {
        let mut command = Command::new(system32("WindowsPowerShell\\v1.0\\powershell.exe"));
        command.creation_flags(CREATE_NO_WINDOW).args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ]);
        command
    }

    /// Runs [`SECURE_SCRIPT`] on `root`.
    fn check(root: &Path, full: &[&str], read: &[&str]) -> Result<Vec<(Finding, PathBuf)>, String> {
        let mut command = powershell(SECURE_SCRIPT);
        command
            .env("BLUETEETH_CHECK_DIR", root)
            .env("BLUETEETH_CHECK_FULL", full.join(","))
            .env("BLUETEETH_CHECK_READ", read.join(","))
            // Whoever may change everything may also own it.
            .env("BLUETEETH_CHECK_OWNERS", full.join(","));
        let output = run(command).map_err(|e| e.to_string())?;
        let found = parse_findings(&String::from_utf8_lossy(&output.stdout));
        if output.status.success() && found.last().is_some_and(|(f, _)| *f == Finding::Done) {
            return Ok(found);
        }
        Err(format!(
            "the check of its owners and permissions failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }

    /// Makes `root` (created if needed) and everything in it changeable by
    /// `full` and readable by `read` only (SIDs), and moves aside what isn't
    /// owned by one of `full`, `root` itself included. Whether `root` was.
    pub(super) fn secure(root: &Path, full: &[&str], read: &[&str]) -> Result<bool, String> {
        let mut moved = false;
        for _ in 0..ROOT_TRIES {
            let mut failed = 0;
            let mut again = false;
            for (finding, path) in check(root, full, read)? {
                match finding {
                    Finding::Done => {}
                    Finding::Failed => {
                        warn!("can't change the permissions of {}", path.display());
                        failed += 1;
                    }
                    Finding::Planted(why) => {
                        if set_aside(&path, why) {
                            again |= path == root;
                        } else if path == root {
                            return Err(format!("it {why} and can't be moved aside"));
                        } else {
                            failed += 1;
                        }
                    }
                }
            }
            if again {
                moved = true;
                continue;
            }
            untrusted().remove(root);
            return if failed == 0 {
                Ok(moved)
            } else {
                Err(format!("{failed} items in it couldn't be secured"))
            };
        }
        untrusted().insert(root.to_owned());
        Err("somebody else keeps making it again".to_owned())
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
    fn whoami_and_the_checks_lines_are_read() {
        assert_eq!(
            parse_whoami("\"oak\\ana\",\"S-1-5-21-16-39-22-1103\"\r\n").as_deref(),
            Some("S-1-5-21-16-39-22-1103")
        );
        assert_eq!(parse_whoami("\"oak\\ana\",\"nobody\""), None);
        assert_eq!(parse_whoami(""), None);
        assert_eq!(
            parse_findings(
                "owner\tC:\\ProgramData\\Blueteeth\\x y\r\nbad line\nother\tC:\\z\ndone\tC:\\ProgramData\\Blueteeth\r\n"
            ),
            [
                (
                    Finding::Planted("is owned by another user"),
                    PathBuf::from(r"C:\ProgramData\Blueteeth\x y")
                ),
                (Finding::Done, PathBuf::from(r"C:\ProgramData\Blueteeth")),
            ]
        );
    }

    #[cfg(windows)]
    fn output_of(program: &str, args: &[&std::ffi::OsStr]) -> String {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{program} {args:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[cfg(windows)]
    fn permissions(path: &Path) -> String {
        output_of("icacls", &[path.as_os_str()])
    }

    #[cfg(windows)]
    fn junction(link: &Path, to: &Path) {
        let args = ["/C", "mklink", "/J"].map(std::ffi::OsStr::new);
        output_of(
            "cmd",
            &[args[0], args[1], args[2], link.as_os_str(), to.as_os_str()],
        );
    }

    /// What was moved aside from `path`.
    #[cfg(windows)]
    fn aside(path: &Path) -> Vec<PathBuf> {
        let name = path.file_name().unwrap().to_string_lossy().into_owned() + UNTRUSTED_MARK;
        fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&name))
            .collect()
    }

    /// A folder is closed to others with everything in it; a junction in it is
    /// moved aside, and what it leads to stays as it is, permissions included.
    #[cfg(windows)]
    #[test]
    fn a_folder_is_closed_and_a_planted_junction_not_followed() {
        let base = temporary_dir("acl");
        let (root, elsewhere) = (base.join("data"), base.join("elsewhere"));
        create_dir(&root.join("secrets")).unwrap();
        create_dir(&elsewhere).unwrap();
        let (key, private) = (
            root.join("secrets").join("node-AB.key"),
            elsewhere.join("private"),
        );
        let everyone: OsString = "*S-1-1-0:F".into();
        for file in [&key, &private] {
            fs::write(file, [1; 32]).unwrap();
            output_of("icacls", &[file.as_os_str(), "/grant".as_ref(), &everyone]);
        }
        let before = (permissions(&elsewhere), permissions(&private));
        let link = root.join("logs");
        junction(&link, &elsewhere);

        let sid = windows::user_sid().unwrap();
        assert_eq!(
            windows::secure(&root, &[&sid, SYSTEM_SID, ADMINISTRATORS_SID], &[]),
            Ok(false),
            "the folder itself is kept"
        );
        assert!(fs::symlink_metadata(&link).is_err(), "moved aside");
        assert_eq!(aside(&link).len(), 1);
        restrict_folder(&root).unwrap(); // what is aside stays there
        assert_eq!(aside(&link).len(), 1);
        assert_eq!(
            (permissions(&elsewhere), permissions(&private)),
            before,
            "the junction wasn't followed"
        );
        let later = root.join("secrets").join("bonds.bin");
        write_private(&later, b"x").unwrap();
        for path in [&root, &root.join("secrets"), &key, &later] {
            // SYSTEM, Administrators and this user.
            let text = permissions(path);
            assert_eq!(text.matches(":(").count(), 3, "{text}");
        }
        assert_eq!(fs::read(&key).unwrap(), [1; 32], "kept");
        fs::remove_dir(&aside(&link)[0]).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    /// A folder made by another account (here: this one, which the service
    /// doesn't trust) is moved aside whole; so is a junction in its place.
    #[cfg(windows)]
    #[test]
    fn a_folder_somebody_else_made_is_moved_aside_whole() {
        // A group, so never the owner of what this account makes.
        const EVERYONE: &str = "S-1-1-0";
        let sid = windows::user_sid().unwrap();
        let base = temporary_dir("planted-root");
        let (root, elsewhere) = (base.join("data"), base.join("elsewhere"));
        create_dir(&root).unwrap();
        create_dir(&elsewhere).unwrap();
        fs::write(root.join("adapters.toml"), "planted").unwrap();
        fs::write(elsewhere.join("file"), "x").unwrap();
        let before = permissions(&elsewhere.join("file"));

        // Every new one is this account's too, so it gives up in the end.
        windows::secure(&root, &[EVERYONE], &[]).unwrap_err();
        let moved = aside(&root);
        assert!(moved.iter().any(|dir| dir.join("adapters.toml").is_file()));
        assert!(is_untrusted(&root.join("adapters.toml")));
        for dir in moved {
            fs::remove_dir_all(&dir).unwrap();
        }

        junction(&root, &elsewhere);
        assert_eq!(
            windows::secure(&root, &[&sid, SYSTEM_SID, ADMINISTRATORS_SID], &[]),
            Ok(true)
        );
        assert!(!is_untrusted(&root), "a new one, its own");
        assert!(root.is_dir() && !root.join("file").exists());
        assert_eq!(permissions(&elsewhere.join("file")), before);
        fs::remove_dir(&aside(&root)[0]).unwrap(); // the junction only
        fs::remove_dir_all(&base).unwrap();
    }
}
