//! The window's files from a folder on this PC instead of those built in
//! (Settings → Advanced, `advanced.window_files`; off by default), so that a
//! change to the window shows with a reload, without a build.
//!
//! Whoever can change those files controls Blueteeth through the window of
//! whoever opens it, so:
//!
//! - Only an administrator's window on this PC sets it (`advanced` is never
//!   changed from the network), and it's never shared with other servers.
//! - Only the window on this PC gets them (`http::Window::handle_from`):
//!   other devices have the files built in.
//! - The folder is refused if somebody who isn't an administrator could
//!   change it, a file in it, or a folder above it ([`check`]). It's looked at
//!   when it's set and once after the service starts.
//! - Only files the window has built in are given out: a new one shows once
//!   it's in [`super::assets`].
//!
//! A file that doesn't work can leave a window that can't turn it off again:
//! `/?built-in` gives out those built in for [`PAUSE`].

// =============================================================================
// Imports
// =============================================================================

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use log::warn;
use serde_json::{json, Value};

use super::Shared;

// =============================================================================
// Constants
// =============================================================================

/// How long `/?built-in` holds.
const PAUSE: Duration = Duration::from_secs(10 * 60);

/// A folder refused is looked at again after this: just after the PC starts,
/// its domain may not answer yet.
const AGAIN: Duration = Duration::from_secs(60);

/// The most one file may have.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Prints `<why>\t<path>` for each item in `BLUETEETH_CHECK_DIR` (and its
/// `pages`), and each folder above it, that somebody other than SYSTEM,
/// TrustedInstaller, an administrator or this program's own account could
/// change, and `done` at the end.
///
/// - What only a new file would get counts in the folder itself, but not
///   above it; `CREATOR OWNER` there is whoever could make one.
/// - Above it, what counts is what would put another folder in its place.
/// - An account that isn't in the Administrators group itself may be through
///   a group of its domain (which then has to answer).
/// - An app's sandbox (`S-1-15-…`) only narrows what its user may do, so it
///   lets nobody else in.
///
/// No modules and no double quotes, as in `private_files`.
#[cfg(windows)]
const CHECK_SCRIPT: &str = r"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$sid = [Security.Principal.SecurityIdentifier]
$trusted = @{ 'S-1-5-18' = 1; 'S-1-5-32-544' = 1; 'S-1-3-4' = 1
  'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464' = 1 }
$trusted[[Security.Principal.WindowsIdentity]::GetCurrent().User.Value] = 1
$name = (New-Object Security.Principal.SecurityIdentifier 'S-1-5-32-544').Translate([Security.Principal.NTAccount]).Value.Split('\')[-1]
$group = [ADSI]('WinNT://./' + $name + ',group')
foreach ($member in @($group.psbase.Invoke('Members'))) {
  $bytes = $member.GetType().InvokeMember('objectSid', 'GetProperty', $null, $member, $null)
  $trusted[(New-Object Security.Principal.SecurityIdentifier ([byte[]]$bytes), 0).Value] = 1
}
# A domain account may be an administrator through a group: Windows is asked for all of its groups, and the answer kept.
function Test-Trusted($who) {
  if ($trusted.ContainsKey($who)) { return $trusted[$who] -eq 1 }
  $trusted[$who] = 0
  if ($who.StartsWith('S-1-5-21-')) {
    try {
      $domain, $user = (New-Object Security.Principal.SecurityIdentifier $who).Translate([Security.Principal.NTAccount]).Value.Split('\')
      $account = New-Object Security.Principal.WindowsIdentity ($user + '@' + $domain)
      if ($account.User.Value -eq $who) {
        foreach ($in in $account.Groups) { if ($trusted[$in.Value] -eq 1) { $trusted[$who] = 1 } }
      }
    } catch { }
  }
  return $trusted[$who] -eq 1
}
function Show-Finding($what, $path) { [Console]::Out.WriteLine($what + [char]9 + $path) }
# Delete, change permissions, take ownership, delete what is inside, and the generic write and all.
$replace = 0x10000 -bor 0x40000 -bor 0x80000 -bor 0x40 -bor 0x40000000 -bor 0x10000000
$write = $replace -bor 0x2 -bor 0x4
function Test-Item($item, $rights, $inside) {
  if ($inside -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -and $item.LinkType) { Show-Finding 'link' $item.FullName; return }
  $access = $item.GetAccessControl('Access, Owner')
  if (-not (Test-Trusted $access.GetOwner($sid).Value)) { Show-Finding 'owner' $item.FullName; return }
  foreach ($rule in $access.GetAccessRules($true, $true, $sid)) {
    if ($rule.AccessControlType -ne 'Allow') { continue }
    $who = $rule.IdentityReference.Value
    if ($who.StartsWith('S-1-15-')) { continue }
    if (($rule.PropagationFlags -band 2) -and (-not $inside -or $who -eq 'S-1-3-0')) { continue }
    if (([int]$rule.FileSystemRights -band $rights) -and -not (Test-Trusted $who)) { Show-Finding 'open' $item.FullName; return }
  }
}
$root = New-Object IO.DirectoryInfo $env:BLUETEETH_CHECK_DIR
Test-Item $root $write $true
$pages = New-Object IO.DirectoryInfo ([IO.Path]::Combine($root.FullName, 'pages'))
if ($pages.Exists) { Test-Item $pages $write $true }
foreach ($folder in @($root, $pages)) {
  if ($folder.Exists) { foreach ($file in $folder.GetFiles()) { Test-Item $file $write $true } }
}
for ($up = $root.Parent; $up; $up = $up.Parent) { Test-Item $up $replace $false }
Show-Finding 'done' $root.FullName
";

// =============================================================================
// Types
// =============================================================================

/// The outcome of a [`check`].
#[derive(Debug)]
struct Checked {
    setting: String,
    found: Result<PathBuf, String>,
    at: Instant,
}

impl Checked {
    fn now(setting: &str) -> Self {
        Self {
            setting: setting.to_owned(),
            found: check(setting),
            at: Instant::now(),
        }
    }

    fn holds(&self, setting: &str) -> bool {
        self.setting == setting && (self.found.is_ok() || self.at.elapsed() < AGAIN)
    }
}

/// What is known of the folder.
#[derive(Debug, Default)]
pub struct WindowFiles {
    /// The setting last looked at.
    checked: Mutex<Option<Checked>>,
    /// Since when those built in are given out all the same.
    paused: Mutex<Option<Instant>>,
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// Looks at `folder` before it's set, or says what is wrong with it.
    ///
    /// # Errors
    /// The problem, for the person setting it.
    pub fn check_window_files(&self, folder: &str) -> Result<(), String> {
        let checked = Checked::now(folder);
        checked.found.as_ref().map_err(Clone::clone)?;
        *lock(&self.window_files.checked) = Some(checked);
        *lock(&self.window_files.paused) = None;
        Ok(())
    }

    /// Gives out the files built in for a while.
    pub fn pause_window_files(&self) {
        *lock(&self.window_files.paused) = Some(Instant::now());
    }

    /// The window's file `path` (as [`super::assets::Asset::path`]) from the
    /// folder; `None`: the one built in counts.
    ///
    /// # Errors
    /// Why it can't be read.
    #[must_use]
    pub fn window_file(&self, path: &str) -> Option<io::Result<Vec<u8>>> {
        let folder = self.config().settings.advanced.window_files.clone();
        if folder.is_empty() || self.window_files_paused() {
            return None;
        }
        // Held while it's looked at: a page asks for 40 files at once.
        let mut checked = lock(&self.window_files.checked);
        if !checked.as_ref().is_some_and(|c| c.holds(&folder)) {
            let now = Checked::now(&folder);
            if let Err(why) = &now.found {
                warn!("the window's files are those built in: {why}");
            }
            *checked = Some(now);
        }
        let root = checked.as_ref()?.found.as_ref().ok()?.clone();
        drop(checked);
        Some(read(&root.join(path.trim_start_matches('/'))))
    }

    /// The state's `service.window_files`: `null` while off.
    #[must_use]
    pub fn window_files_json(&self) -> Value {
        let folder = self.config().settings.advanced.window_files.clone();
        if folder.is_empty() {
            return Value::Null;
        }
        // Not waited for: the page asked for its files before.
        let checked = self.window_files.checked.try_lock().ok();
        let problem = checked.as_ref().and_then(|c| {
            let c = c.as_ref().filter(|c| c.setting == folder)?;
            c.found.as_ref().err().cloned()
        });
        json!({ "paused": self.window_files_paused(), "problem": problem })
    }

    fn window_files_paused(&self) -> bool {
        lock(&self.window_files.paused).is_some_and(|since| since.elapsed() < PAUSE)
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The folder `setting` names, with no links left in its path, if it has the
/// window's files and only administrators can change them.
fn check(setting: &str) -> Result<PathBuf, String> {
    let path = Path::new(setting);
    if !path.is_absolute() {
        return Err("give the folder's whole path".into());
    }
    let real = std::fs::canonicalize(path).map_err(|e| format!("can't open {setting}: {e}"))?;
    let real = plain(&real).ok_or("the folder has to be on this PC, not on the network")?;
    for file in ["index.html", "app.js"] {
        if !real.join(file).is_file() {
            return Err(format!(
                "{setting} doesn't have the window's files (no {file})"
            ));
        }
    }
    only_administrators_change(&real)?;
    Ok(real)
}

/// `C:\…` for Windows' `\\?\C:\…`; `None` for a network path.
fn plain(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    (!text.starts_with(r"UNC\") && !text.starts_with(r"\\")).then(|| PathBuf::from(text))
}

/// What a finding of the check means.
fn problem(what: &str, path: &str) -> String {
    match what {
        "link" => format!("{path} is a link"),
        "owner" => format!("{path} belongs to somebody who isn't an administrator"),
        _ => format!("somebody who isn't an administrator can change {path}"),
    }
}

/// A plain file, not a link.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    let about = std::fs::symlink_metadata(path)?;
    if !about.is_file() || about.len() > MAX_BYTES {
        return Err(io::Error::other("not a plain file, or too large"));
    }
    std::fs::read(path)
}

#[cfg(windows)]
fn only_administrators_change(folder: &Path) -> Result<(), String> {
    let output = crate::private_files::powershell(CHECK_SCRIPT)
        .env("BLUETEETH_CHECK_DIR", folder)
        .output()
        .map_err(|e| format!("can't check who may change it: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines().filter_map(|l| l.split_once('\t'));
    match lines.next() {
        Some(("done", _)) if output.status.success() => Ok(()),
        Some((what, path)) if what != "done" => Err(problem(what, path)),
        _ => {
            warn!(
                "window files: the check of {} failed: {}",
                folder.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
            Err("can't check who may change it".into())
        }
    }
}

/// Everything in it belongs to root (or this program's own account), and
/// nobody else may write there.
#[cfg(unix)]
fn only_administrators_change(folder: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    /// Others may only remove what is theirs there, as in `/tmp`.
    const STICKY: u32 = 0o1000;

    let failed = |e: io::Error| format!("can't check who may change it: {e}");
    let own = std::fs::metadata("/proc/self").map_or(0, |m| m.uid());
    let look = |path: &Path, above: bool| {
        let about = std::fs::symlink_metadata(path).map_err(failed)?;
        let shown = path.display().to_string();
        if about.file_type().is_symlink() {
            return Err(problem("link", &shown));
        }
        if about.uid() != 0 && about.uid() != own {
            return Err(problem("owner", &shown));
        }
        if about.mode() & 0o022 != 0 && !(above && about.mode() & STICKY != 0) {
            return Err(problem("open", &shown));
        }
        Ok(())
    };
    for above in folder.ancestors().skip(1) {
        look(above, true)?;
    }
    for dir in [folder.to_owned(), folder.join("pages")] {
        if !dir.exists() {
            continue;
        }
        look(&dir, false)?;
        for entry in std::fs::read_dir(&dir).map_err(failed)? {
            look(&entry.map_err(failed)?.path(), false)?;
        }
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_of_this_pc_with_the_windows_files_is_taken() {
        assert!(check("web").is_err(), "not a whole path");
        assert!(check(&std::env::temp_dir().join("bt-none").to_string_lossy()).is_err());
        assert_eq!(plain(Path::new(r"\\?\UNC\nas\web")), None);
        assert_eq!(plain(Path::new(r"\\nas\web")), None);
        let local = plain(Path::new(r"\\?\C:\web"));
        assert_eq!(local, Some(PathBuf::from(r"C:\web")));
        let empty = std::env::temp_dir().join(format!("bt-window-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        let why = check(&empty.to_string_lossy()).unwrap_err();
        assert!(why.contains("index.html"), "{why}");
        std::fs::remove_dir_all(&empty).unwrap();
    }

    /// The check itself, on Windows' own permissions: one of this
    /// administrator's is taken, one everybody may change refused.
    #[cfg(windows)]
    #[test]
    fn a_folder_others_can_change_is_refused() {
        let dir = std::env::temp_dir().join(format!("bt-window-open-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("pages")).unwrap();
        for file in ["index.html", "app.js", "pages/home.js"] {
            std::fs::write(dir.join(file), "x").unwrap();
        }
        let own = check(&dir.to_string_lossy());
        assert!(own.is_ok(), "{own:?}");
        let open = std::process::Command::new("icacls")
            .arg(dir.join("pages"))
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)(M)"])
            .output()
            .unwrap();
        assert!(open.status.success());
        let why = check(&dir.to_string_lossy()).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(why.contains("isn't an administrator"), "{why}");
    }
}
