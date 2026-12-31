//! The window's files from a folder on this PC instead of those built in
//! (Settings → Advanced, `advanced.window_files`; off by default), so that a
//! change to the window shows with a reload, without a build.
//!
//! `POST /api/v1/window-files` `{"on": true}` makes the folder ([`FOLDER`])
//! with the files built in, for whoever turns it on to change; `{"on": false}`
//! turns it off and leaves the folder; `{"open": true}` has the tray icon open
//! it. After an upgrade its files become the new version's, as the service
//! starts; one that somebody changed is moved aside if the new version has
//! another ([`fill`]), and the window says so until `{"seen": true}`.
//! `advanced.window_files` can also name a folder of one's own, which nothing
//! is written to.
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
//!   when it's set and once as the service starts.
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
use sha2::{Digest, Sha256};

use super::assets::ASSETS;
use super::pairing::{refused, Refused};
use super::Shared;
use crate::private_files;
use crate::updates::VERSION;

// =============================================================================
// Constants
// =============================================================================

/// The route, for this PC only.
pub const API: &str = "/api/v1/window-files";

/// The folder it makes, beside the data folder.
const FOLDER: &str = "Blueteeth Window";

/// What was written to the folder: `version`, each file's SHA-256, and
/// `upgraded` (`{"version", "moved"}`) until somebody has seen it. It also
/// marks the folder as one it made.
const WRITTEN: &str = "built-in.json";

/// How long `/?built-in` holds.
const PAUSE: Duration = Duration::from_secs(10 * 60);

/// A folder refused is looked at again after this: just after the PC starts,
/// its domain may not answer yet.
const AGAIN: Duration = Duration::from_secs(60);

/// The most one file may have.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Prints `<why>\t<path>` for each item in `BLUETEETH_CHECK_DIR` (and its
/// `pages`), and each folder above it, that somebody other than SYSTEM,
/// TrustedInstaller, an administrator, the account in `BLUETEETH_CHECK_FULL` or this program's own account could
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
if ($env:BLUETEETH_CHECK_FULL) { $trusted[$env:BLUETEETH_CHECK_FULL] = 1 }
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
    /// What [`WRITTEN`] says; null for a folder of one's own.
    written: Value,
    at: Instant,
}

impl Checked {
    /// `sid`: an account known to be an administrator's.
    fn now(setting: &str, sid: Option<&str>) -> Self {
        let mut written = Value::Null;
        let found = check(setting, sid).and_then(|root| {
            if root.join(WRITTEN).is_file() {
                written = fill(&root)?;
            }
            Ok(root)
        });
        Self {
            setting: setting.to_owned(),
            found,
            written,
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
        self.take_window_files(folder, None)
    }

    /// `POST /api/v1/window-files`; `sid`: the account that asks.
    ///
    /// # Errors
    /// [`Refused`]: 400 for what isn't asked right, 409 if there's no tray
    /// icon to open it, 500 if the folder can't be made.
    pub fn window_files_asked(
        &self,
        body: &[u8],
        sid: &dyn Fn() -> Option<String>,
    ) -> Result<Value, Refused> {
        let asked: Value = serde_json::from_slice(body).unwrap_or_default();
        if asked["open"] == "progress" {
            // The window is Edge's; the owner's browser may be another.
            let advanced = self.config().settings.advanced.clone();
            if !advanced.developer || advanced.progress_url.is_empty() {
                return Err(refused(409, "It's off"));
            }
            if !self.open_address(&advanced.progress_url) {
                return Err(refused(409, "The Blueteeth tray icon isn't running"));
            }
            return Ok(json!({}));
        }
        if asked["open"] == true {
            let folder = self.config().settings.advanced.window_files.clone();
            if folder.is_empty() {
                return Err(refused(409, "It's off"));
            }
            if !self.open_folder(&folder) {
                let why = format!("The Blueteeth tray icon isn't running. Open {folder} yourself");
                return Err(refused(409, &why));
            }
            return Ok(json!({}));
        }
        if asked["seen"] == true {
            self.upgrade_seen()
                .map_err(|e| refused(500, format!("Can't write to the folder: {e}")))?;
            return Ok(json!({}));
        }
        let folder = match asked["on"].as_bool() {
            Some(true) => {
                let root = self.window_folder().ok_or_else(|| {
                    refused(500, "There's no place for the folder on this computer")
                })?;
                self.make_window_files(&root, sid().as_deref())
                    .map_err(|why| refused(500, format!("Can't make {}: {why}", root.display())))?
            }
            Some(false) => String::new(),
            None => return Err(refused(400, "send on or open")),
        };
        self.edit_settings(|c| {
            c.settings.advanced.window_files.clone_from(&folder);
            Ok(())
        })?;
        log::info!(
            "window: files from a folder: {}",
            if folder.is_empty() { "off" } else { &folder }
        );
        Ok(json!({ "applies": "now", "folder": folder }))
    }

    /// Where the folder is made: beside the data folder on Windows (in it,
    /// the start-up check would take the account's permission away), beside
    /// the settings elsewhere.
    fn window_folder(&self) -> Option<PathBuf> {
        match private_files::data_folder() {
            Some(data) => Some(data.with_file_name(FOLDER)),
            None => Some(self.config_path.as_ref()?.with_file_name("window-files")),
        }
    }

    /// Makes `root`, for the administrator `sid` to change, with the files
    /// built in. Its path.
    fn make_window_files(&self, root: &Path, sid: Option<&str>) -> Result<String, String> {
        private_files::folder_for(root, sid)?;
        fill(root)?;
        let folder = root.to_string_lossy().into_owned();
        self.take_window_files(&folder, sid)?;
        Ok(folder)
    }

    /// The note about the upgraded files has been seen.
    fn upgrade_seen(&self) -> io::Result<()> {
        let mut checked = lock(&self.window_files.checked);
        let Some(checked) = checked.as_mut() else {
            return Ok(());
        };
        if let (Ok(root), Some(written)) = (&checked.found, checked.written.as_object_mut()) {
            if written.remove("upgraded").is_some() {
                let text = checked.written.to_string();
                private_files::write_private(&root.join(WRITTEN), text.as_bytes())?;
            }
        }
        Ok(())
    }

    fn take_window_files(&self, folder: &str, sid: Option<&str>) -> Result<(), String> {
        let checked = Checked::now(folder, sid);
        checked.found.as_ref().map_err(Clone::clone)?;
        *lock(&self.window_files.checked) = Some(checked);
        *lock(&self.window_files.paused) = None;
        Ok(())
    }

    /// Gives out the files built in for a while.
    pub fn pause_window_files(&self) {
        *lock(&self.window_files.paused) = Some(Instant::now());
    }

    /// Looks at the folder as the service starts, so that its files are this
    /// version's before anybody opens the window or the folder.
    pub fn start_window_files(self: &std::sync::Arc<Self>) {
        let folder = self.config().settings.advanced.window_files.clone();
        if !folder.is_empty() {
            let shared = self.clone();
            std::thread::spawn(move || drop(shared.checked_window_files(&folder)));
        }
    }

    /// What is known of `folder`, looked at first if need be.
    fn checked_window_files(&self, folder: &str) -> std::sync::MutexGuard<'_, Option<Checked>> {
        // Held while it's looked at: a page asks for 40 files at once.
        let mut checked = lock(&self.window_files.checked);
        if !checked.as_ref().is_some_and(|c| c.holds(folder)) {
            let now = Checked::now(folder, None);
            if let Err(why) = &now.found {
                warn!("the window's files are those built in: {why}");
            }
            *checked = Some(now);
        }
        checked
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
        let checked = self.checked_window_files(&folder);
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
        let known = checked
            .as_deref()
            .and_then(Option::as_ref)
            .filter(|c| c.setting == folder);
        json!({
            "paused": self.window_files_paused(),
            "problem": known.and_then(|c| c.found.as_ref().err()),
            "made": known.is_some_and(|c| !c.written.is_null()),
            "upgraded": known.map(|c| &c.written["upgraded"]),
        })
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
fn check(setting: &str, sid: Option<&str>) -> Result<PathBuf, String> {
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
    only_administrators_change(&real, sid)?;
    Ok(real)
}

fn hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Brings the files in `root` to those built in and gives what [`WRITTEN`]
/// then says. A file changed there is kept while the one built in is as it
/// was; if that is another by now, the changed one is moved to a folder of
/// its own ([`set_aside`]), as the window's files only work together.
fn fill(root: &Path) -> Result<Value, String> {
    let failed = |path: &Path, e: &io::Error| format!("can't write {}: {e}", path.display());
    let pages = root.join("pages");
    if !pages.exists() {
        std::fs::create_dir(&pages).map_err(|e| failed(&pages, &e))?;
    }
    for dir in [root, &pages] {
        // Nothing is written through a link.
        if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return Err(problem("link", &dir.display().to_string()));
        }
    }
    let list = root.join(WRITTEN);
    let first = !list.exists();
    let before: Value = read(&list)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut written = json!({ "version": VERSION });
    let mut moved = Vec::new();
    for asset in ASSETS {
        let name = asset.path.trim_start_matches('/');
        let path = root.join(name);
        let new = hash(asset.body.as_bytes());
        written[asset.path] = json!(new);
        let there = match read(&path) {
            Ok(bytes) => Some(hash(&bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("can't read {}: {e}", path.display())),
        };
        if there.as_ref() == Some(&new) {
            continue;
        }
        let was = before[asset.path].as_str();
        if there.is_some() && there.as_deref() != was {
            if first || was == Some(&new) {
                continue; // changed there, not here
            }
            moved.push(set_aside(root, name).map_err(|e| failed(&path, &e))?);
        }
        private_files::write_private(&path, asset.body.as_bytes())
            .map_err(|e| failed(&path, &e))?;
    }
    // Said in the window until somebody has seen it.
    let unseen = &before["upgraded"];
    if !first && (before["version"] != VERSION || !moved.is_empty()) {
        let mut all = unseen["moved"].as_array().cloned().unwrap_or_default();
        all.extend(moved.into_iter().map(Value::from));
        written["upgraded"] = json!({ "version": VERSION, "moved": all });
    } else if !unseen.is_null() {
        written["upgraded"] = unseen.clone();
    }
    if written != before {
        private_files::write_private(&list, written.to_string().as_bytes())
            .map_err(|e| failed(&list, &e))?;
    }
    Ok(written)
}

/// Moves the file `name` in `root` to `Changed before <version>` there,
/// never over one that is there already. Its new path in `root`.
fn set_aside(root: &Path, name: &str) -> io::Result<String> {
    for n in 1..=99 {
        let folder = match n {
            1 => format!("Changed before {VERSION}"),
            n => format!("Changed before {VERSION} ({n})"),
        };
        let to = root.join(&folder).join(name);
        if std::fs::symlink_metadata(&to).is_ok() {
            continue;
        }
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::rename(root.join(name), &to)?;
        return Ok(format!("{folder}/{name}"));
    }
    Err(io::Error::other("too many set aside already"))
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
fn only_administrators_change(folder: &Path, sid: Option<&str>) -> Result<(), String> {
    let output = crate::private_files::powershell(CHECK_SCRIPT)
        .env("BLUETEETH_CHECK_DIR", folder)
        .env("BLUETEETH_CHECK_FULL", sid.unwrap_or_default())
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
fn only_administrators_change(folder: &Path, _sid: Option<&str>) -> Result<(), String> {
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
    fn an_upgrade_brings_every_file_up_to_date_and_loses_no_change() {
        let dir = std::env::temp_dir().join(format!("bt-window-fill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = fill(&dir).unwrap();
        assert!(first.get("upgraded").is_none(), "new, not upgraded");
        for asset in ASSETS {
            let path = dir.join(asset.path.trim_start_matches('/'));
            assert_eq!(std::fs::read(path).unwrap(), asset.body.as_bytes());
        }
        let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        // Changed by hand, and one removed.
        std::fs::write(dir.join("looks.js"), "mine").unwrap();
        std::fs::remove_file(dir.join("app.css")).unwrap();
        assert_eq!(fill(&dir).unwrap(), first, "the same version");
        assert_eq!(text("looks.js"), "mine");
        assert!(!text("app.css").is_empty());
        // As an older version left it, with two files changed: dom.js is the
        // same in both versions, pages/home.js isn't.
        let older = |written: &mut Value| {
            written["version"] = "0.0.1".into();
            for file in ["/api.js", "/pages/home.js"] {
                written[file] = hash(b"older").into();
            }
            std::fs::write(dir.join(WRITTEN), written.to_string()).unwrap();
        };
        older(&mut first.clone());
        std::fs::write(dir.join("api.js"), "older").unwrap();
        std::fs::write(dir.join("pages/home.js"), "my home").unwrap();
        let now = fill(&dir).unwrap();
        let aside = format!("Changed before {VERSION}/pages/home.js");
        let said = json!({ "version": VERSION, "moved": [aside] });
        assert_eq!(now["upgraded"], said);
        assert_eq!(text(&aside), "my home");
        for asset in ASSETS.iter().filter(|a| a.path != "/looks.js") {
            assert_eq!(text(asset.path.trim_start_matches('/')), asset.body);
        }
        assert_eq!(text("looks.js"), "mine", "still fits");
        assert_eq!(fill(&dir).unwrap(), now, "said until it's seen");
        // The same again: the one set aside first isn't written over.
        older(&mut now.clone());
        std::fs::write(dir.join("pages/home.js"), "my second").unwrap();
        let moved = fill(&dir).unwrap()["upgraded"]["moved"].clone();
        assert_eq!(moved.as_array().unwrap().len(), 2);
        assert_eq!(text(&aside), "my home");
        assert_eq!(text(moved[1].as_str().unwrap()), "my second");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Made for this account, it passes the check.
    #[cfg(windows)]
    #[test]
    fn a_folder_it_makes_can_be_used() {
        use crate::web::settings::Config;
        let dir = std::env::temp_dir().join(format!("bt-window-made-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Shared::new(Config::default(), None, std::sync::Arc::default());
        let folder = shared.make_window_files(&dir, None).unwrap();
        let _ = shared.edit_settings(|c| {
            c.settings.advanced.window_files = folder;
            Ok(())
        });
        std::fs::write(dir.join("app.js"), "mine").unwrap();
        assert_eq!(shared.window_file("/app.js").unwrap().unwrap(), b"mine");
        let state = shared.window_files_json();
        assert_eq!(
            (&state["problem"], &state["made"]),
            (&Value::Null, &json!(true))
        );
        // After an upgrade, until it's seen.
        let list = dir.join(WRITTEN);
        let was = std::fs::read_to_string(&list).unwrap();
        std::fs::write(&list, was.replace(VERSION, "0.0.1")).unwrap();
        *lock(&shared.window_files.checked) = None;
        shared.window_file("/app.js").unwrap().unwrap();
        assert_eq!(shared.window_files_json()["upgraded"]["version"], VERSION);
        shared
            .window_files_asked(br#"{"seen": true}"#, &|| None)
            .unwrap();
        assert!(shared.window_files_json()["upgraded"].is_null());
        assert_eq!(std::fs::read_to_string(&list).unwrap(), was);
        let asked = shared.window_files_asked(br#"{"open": true}"#, &|| None);
        assert!(asked.is_err(), "no tray icon");
        let _ = shared.popup_after(None); // one asks
        assert!(shared
            .window_files_asked(br#"{"open": true}"#, &|| None)
            .is_ok());
        shared
            .window_files_asked(br#"{"on": false}"#, &|| None)
            .unwrap();
        assert!(shared.window_file("/app.js").is_none());
        assert!(dir.join("app.js").is_file(), "left there");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_progress_page_opens_through_the_tray_while_its_on() {
        let shared = Shared::new(
            crate::web::Config::default(),
            None,
            std::sync::Arc::default(),
        );
        let open = || shared.window_files_asked(br#"{"open": "progress"}"#, &|| None);
        let after = shared.popup_after(None)["n"].as_u64();
        assert!(open().is_err(), "off");
        shared
            .edit_settings(|c| {
                c.settings.advanced.progress_url = "https://example.com/p".into();
                Ok(())
            })
            .unwrap();
        assert!(open().is_err(), "without developer mode");
        shared
            .edit_settings(|c| {
                c.settings.advanced.developer = true;
                Ok(())
            })
            .unwrap();
        assert!(open().is_ok());
        assert_eq!(
            shared.popup_after(after)["address"],
            "https://example.com/p"
        );
    }

    #[test]
    fn only_a_folder_of_this_pc_with_the_windows_files_is_taken() {
        assert!(check("web", None).is_err(), "not a whole path");
        assert!(check(
            &std::env::temp_dir().join("bt-none").to_string_lossy(),
            None
        )
        .is_err());
        assert_eq!(plain(Path::new(r"\\?\UNC\nas\web")), None);
        assert_eq!(plain(Path::new(r"\\nas\web")), None);
        let local = plain(Path::new(r"\\?\C:\web"));
        assert_eq!(local, Some(PathBuf::from(r"C:\web")));
        let empty = std::env::temp_dir().join(format!("bt-window-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        let why = check(&empty.to_string_lossy(), None).unwrap_err();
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
        let own = check(&dir.to_string_lossy(), None);
        assert!(own.is_ok(), "{own:?}");
        let open = std::process::Command::new("icacls")
            .arg(dir.join("pages"))
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)(M)"])
            .output()
            .unwrap();
        assert!(open.status.success());
        let why = check(&dir.to_string_lossy(), None).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(why.contains("isn't an administrator"), "{why}");
    }
}
