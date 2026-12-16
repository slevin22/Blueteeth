//! Moving the data folders from before the rename to Roam BT
//! (docs/rename.md). Until 2026-12-16 the project was called Roamba, and
//! its folders were named that way:
//!
//! | Before | Now |
//! |---|---|
//! | `%ProgramData%\Roamba` | `%ProgramData%\RoamBT` (settings, keys, pairings, logs) |
//! | `%LOCALAPPDATA%\Roamba` | `%LOCALAPPDATA%\RoamBT` (window token, signing key) |
//! | `~/.config/roamba` | `~/.config/roambt` (settings, keys, pairings, logs) |
//! | `~/.local/share/roamba` | `~/.local/share/roambt` (window token, signing key) |
//! | `/etc/roamba` | `/etc/roambt` (keys, when the service once ran as root) |
//!
//! [`run_default`] runs once at start-up, before anything in those folders
//! is read or written. For each pair:
//!
//! - Only the old folder: it is renamed to the new name. If that fails
//!   (another volume, a file held open), it is copied to a temporary folder
//!   beside the new one, every file is compared byte for byte, the copy is
//!   renamed into place, and the old folder is renamed `<old>.migrated`;
//!   if even that fails, a `MOVED-TO-ROAM-BT.txt` in it says where the data
//!   went. The old folder is never deleted.
//! - Both: the new one is used and a warning logged; nothing is merged.
//! - Neither, or only the new one: nothing to do.
//!
//! After a move the private folders (the data folder on Windows, the
//! secrets and signing folders) are made private again
//! ([`private_files::restrict_folder`]): a copy takes the new parent's
//! permissions. What moved is logged as paths and counts, never contents.
//!
//! The rename and the restriction are passed in ([`Hooks`]), so the tests
//! can make a rename fail as a locked file or another volume would.

// =============================================================================
// Imports
// =============================================================================

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use log::{log, warn, Level};
use thiserror::Error;

use crate::private_files;

// =============================================================================
// Constants
// =============================================================================

/// The folders' name on Windows before the rename (kept to find them).
pub const OLD_NAME_WINDOWS: &str = "Roamba";
/// The folders' name on Windows now.
pub const NEW_NAME_WINDOWS: &str = "RoamBT";
/// The folders' name elsewhere before the rename (kept to find them).
pub const OLD_NAME_UNIX: &str = "roamba";
/// The folders' name elsewhere now.
pub const NEW_NAME_UNIX: &str = "roambt";

/// What an old folder left behind after a copy is renamed to: `Roamba.migrated`.
pub const LEFT_BEHIND_SUFFIX: &str = ".migrated";

/// Written into an old folder that was copied but couldn't be renamed.
pub const README_NAME: &str = "MOVED-TO-ROAM-BT.txt";

// =============================================================================
// Types
// =============================================================================

/// One old folder and where its data goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    /// The folder from before the rename.
    pub old: PathBuf,
    /// Its new place.
    pub new: PathBuf,
    /// Folders in it made private again after a move, relative to it (an
    /// empty path: the folder itself). Ones that don't exist are skipped.
    pub private: Vec<PathBuf>,
    /// Whether start-up stops when it can't be moved. The service won't
    /// start with empty folders while the data is still in the old place:
    /// it would make new keys the nodes don't know.
    pub required: bool,
}

/// What [`migrate`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// There was no old folder.
    Nothing,
    /// Both folders exist: the new one is used, the old one left as it is.
    BothExist,
    /// The old folder was renamed to the new name.
    Renamed,
    /// The old folder was copied; it is now `left` (renamed `.migrated`, or
    /// still at its old name with a README in it).
    Copied {
        /// Where the old folder is now.
        left: PathBuf,
    },
}

/// What [`migrate`] did, and the lines to log about it (paths and counts
/// only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The outcome.
    pub outcome: Outcome,
    /// Log lines, in order.
    pub lines: Vec<(Level, String)>,
}

/// Why a folder couldn't be moved. Nothing was changed: the old folder is
/// as it was, and no new one was made.
#[derive(Debug, Error)]
#[error(
    "couldn't move {old} to {new}: {reason}. Nothing was changed; close anything using \
     those folders and start Roam BT again"
)]
pub struct MigrateError {
    /// The old folder.
    pub old: String,
    /// The new folder.
    pub new: String,
    /// What went wrong.
    pub reason: String,
}

/// The operations [`migrate`] uses that tests replace.
pub struct Hooks<'a> {
    /// Renames a folder (`std::fs::rename`).
    pub rename: &'a dyn Fn(&Path, &Path) -> io::Result<()>,
    /// Makes a folder private ([`private_files::restrict_folder`]).
    pub restrict: &'a dyn Fn(&Path) -> Result<(), String>,
}

impl Hooks<'static> {
    /// The real ones.
    #[must_use]
    pub fn system() -> Self {
        Self {
            rename: &|from, to| fs::rename(from, to),
            restrict: &private_files::restrict_folder,
        }
    }
}

/// Files and bytes copied.
#[derive(Debug, Default)]
struct Counts {
    files: u64,
    bytes: u64,
    links_skipped: u64,
}

// =============================================================================
// Public API
// =============================================================================

/// The folders to move on this system, from the environment.
#[must_use]
pub fn default_moves() -> Vec<Move> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        let mut moves = Vec::new();
        if let Some(base) = var("ProgramData") {
            moves.push(windows_move(&base, vec![PathBuf::new()]));
        }
        if let Some(base) = var("LOCALAPPDATA") {
            moves.push(windows_move(&base, vec![PathBuf::from("signing")]));
        }
        moves
    } else {
        let mut moves = Vec::new();
        if let Some(home) = var("HOME") {
            moves.push(unix_move(&home.join(".config"), "secrets", true));
            moves.push(unix_move(
                &home.join(".local").join("share"),
                "signing",
                true,
            ));
        }
        // Only usable when the service runs as root (tunnel::keys); a user's
        // service can't move it and uses its own folder anyway.
        moves.push(unix_move(Path::new("/etc"), "secrets", false));
        moves
    }
}

/// Moves each of [`default_moves`] and logs what happened.
///
/// # Errors
/// [`MigrateError`] for a required folder that couldn't be moved; a
/// folder that isn't required only gets a warning.
pub fn run_default() -> Result<(), MigrateError> {
    let hooks = Hooks::system();
    for wanted in default_moves() {
        match migrate(&wanted, &hooks) {
            Ok(report) => {
                for (level, line) in report.lines {
                    log!(level, "{line}");
                }
            }
            Err(e) if wanted.required => return Err(e),
            Err(e) => warn!("{e}"),
        }
    }
    Ok(())
}

/// Moves one old folder to its new place (see the module notes).
///
/// # Errors
/// [`MigrateError`] if neither the rename nor the copy worked; the old
/// folder is then as it was, and no new folder was made.
pub fn migrate(wanted: &Move, hooks: &Hooks<'_>) -> Result<Report, MigrateError> {
    let mut lines = Vec::new();
    let (old, new) = (&wanted.old, &wanted.new);
    if !is_dir(old) {
        return Ok(Report {
            outcome: Outcome::Nothing,
            lines,
        });
    }
    if fs::symlink_metadata(new).is_ok() {
        lines.push((
            Level::Warn,
            format!(
                "rename: both {} and {} exist; using {} and leaving the old folder as it is \
                 (nothing merged)",
                old.display(),
                new.display(),
                new.display()
            ),
        ));
        return Ok(Report {
            outcome: Outcome::BothExist,
            lines,
        });
    }
    let error = |reason: String| MigrateError {
        old: old.display().to_string(),
        new: new.display().to_string(),
        reason,
    };
    if let Some(parent) = new.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| error(format!("can't make {}: {e}", parent.display())))?;
    }

    let outcome = match (hooks.rename)(old, new) {
        Ok(()) => {
            lines.push((
                Level::Info,
                format!("rename: moved {} to {}", old.display(), new.display()),
            ));
            Outcome::Renamed
        }
        Err(e) => {
            lines.push((
                Level::Info,
                format!(
                    "rename: can't rename {} ({e}); copying it to {} instead",
                    old.display(),
                    new.display()
                ),
            ));
            let counts = copy_into_place(old, new, hooks).map_err(error)?;
            lines.push((
                Level::Info,
                format!(
                    "rename: copied {} files ({} bytes) from {} to {}, each checked byte for byte",
                    counts.files,
                    counts.bytes,
                    old.display(),
                    new.display()
                ),
            ));
            if counts.links_skipped > 0 {
                lines.push((
                    Level::Warn,
                    format!(
                        "rename: {} links in {} were not followed or copied",
                        counts.links_skipped,
                        old.display()
                    ),
                ));
            }
            let left = leave_behind(old, new, hooks, &mut lines);
            Outcome::Copied { left }
        }
    };

    for relative in &wanted.private {
        let dir = new.join(relative);
        if !is_dir(&dir) {
            continue;
        }
        match (hooks.restrict)(&dir) {
            Ok(()) => lines.push((
                Level::Info,
                format!("rename: {} is private again", dir.display()),
            )),
            Err(e) => lines.push((
                Level::Warn,
                format!("rename: can't make {} private again: {e}", dir.display()),
            )),
        }
    }
    Ok(Report { outcome, lines })
}

// =============================================================================
// Helpers
// =============================================================================

fn windows_move(base: &Path, private: Vec<PathBuf>) -> Move {
    Move {
        old: base.join(OLD_NAME_WINDOWS),
        new: base.join(NEW_NAME_WINDOWS),
        private,
        required: true,
    }
}

fn unix_move(base: &Path, private: &str, required: bool) -> Move {
    Move {
        old: base.join(OLD_NAME_UNIX),
        new: base.join(NEW_NAME_UNIX),
        private: vec![PathBuf::from(private)],
        required,
    }
}

/// A real folder (not a link to one).
fn is_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Copies `old` to a temporary folder beside `new`, checks it, and renames
/// it to `new`. On failure the temporary folder is removed.
fn copy_into_place(old: &Path, new: &Path, hooks: &Hooks<'_>) -> Result<Counts, String> {
    let mut name = new.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".partial-{}", std::process::id()));
    let staging = new.with_file_name(name);
    let _ = fs::remove_dir_all(&staging); // only ever ours, from a failed try
    let result = (|| {
        let mut counts = Counts::default();
        copy_tree(old, &staging, &mut counts).map_err(|e| format!("copying failed: {e}"))?;
        match same_tree(old, &staging) {
            Ok(true) => {}
            Ok(false) => return Err("the copy didn't match the original".to_owned()),
            Err(e) => return Err(format!("checking the copy failed: {e}")),
        }
        (hooks.rename)(&staging, new).map_err(|e| format!("can't put the copy in place: {e}"))?;
        Ok(counts)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn copy_tree(from: &Path, to: &Path, counts: &mut Counts) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?; // not following links
        let target = to.join(entry.file_name());
        if kind.is_symlink() {
            counts.links_skipped += 1;
        } else if kind.is_dir() {
            copy_tree(&entry.path(), &target, counts)?;
        } else {
            counts.bytes += fs::copy(entry.path(), &target)?;
            counts.files += 1;
        }
    }
    Ok(())
}

/// Whether every file and folder in `from` (links aside) is in `to` with
/// the same bytes.
fn same_tree(from: &Path, to: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let other = to.join(entry.file_name());
        let same = if kind.is_symlink() {
            true
        } else if kind.is_dir() {
            is_dir(&other) && same_tree(&entry.path(), &other)?
        } else {
            fs::read(entry.path())? == fs::read(&other)?
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Renames the copied `old` to `<old>.migrated` (or `.migrated-2`…), or
/// failing that writes a README in it. Returns where it is now.
fn leave_behind(
    old: &Path,
    new: &Path,
    hooks: &Hooks<'_>,
    lines: &mut Vec<(Level, String)>,
) -> PathBuf {
    let base = old
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut last_error = None;
    for n in 1..=9 {
        let name = if n == 1 {
            format!("{base}{LEFT_BEHIND_SUFFIX}")
        } else {
            format!("{base}{LEFT_BEHIND_SUFFIX}-{n}")
        };
        let target = old.with_file_name(name);
        if fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        match (hooks.rename)(old, &target) {
            Ok(()) => {
                lines.push((
                    Level::Info,
                    format!(
                        "rename: the old folder is kept as {} (no longer used)",
                        target.display()
                    ),
                ));
                return target;
            }
            Err(e) => {
                last_error = Some(e);
                break;
            }
        }
    }
    let readme = old.join(README_NAME);
    let text = format!(
        "Roam BT (called Roamba before) now keeps this data in:\r\n{}\r\n\r\n\
         This folder is the copy it was moved from. It couldn't be renamed when it was \
         copied, and Roam BT no longer uses it. Delete it once Roam BT works.\r\n",
        new.display()
    );
    let why = last_error.map_or_else(|| "too many old copies".to_owned(), |e| e.to_string());
    match fs::write(&readme, text) {
        Ok(()) => lines.push((
            Level::Warn,
            format!(
                "rename: can't rename the old folder {} ({why}); it is no longer used, and {} \
                 says where its data went",
                old.display(),
                readme.display()
            ),
        )),
        Err(e) => lines.push((
            Level::Warn,
            format!(
                "rename: can't rename the old folder {} ({why}) or write {README_NAME} in it \
                 ({e}); it is no longer used",
                old.display()
            ),
        )),
    }
    old.to_owned()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    const SECRET: &str = "4f1d-very-secret-key-bytes-9c2e";

    /// A fake root with an old folder like the real one.
    fn bench(name: &str) -> (PathBuf, Move) {
        let root =
            std::env::temp_dir().join(format!("roambt-migrate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let old = root.join(OLD_NAME_WINDOWS);
        fs::create_dir_all(old.join("secrets")).unwrap();
        fs::create_dir_all(old.join("logs")).unwrap();
        fs::write(old.join("config.toml"), "[mqtt]\nbase_topic = \"roamba\"\n").unwrap();
        fs::write(old.join("secrets").join("node-AB12.key"), SECRET).unwrap();
        fs::write(old.join("secrets").join("bonds.bin"), [0u8, 1, 2, 255]).unwrap();
        fs::write(old.join("logs").join("roamba-2026-12-16.log"), "line\n").unwrap();
        let wanted = Move {
            old,
            new: root.join(NEW_NAME_WINDOWS),
            private: vec![
                PathBuf::new(),
                PathBuf::from("secrets"),
                PathBuf::from("absent"),
            ],
            required: true,
        };
        (root, wanted)
    }

    fn assert_moved_data(new: &Path) {
        assert_eq!(
            fs::read_to_string(new.join("config.toml")).unwrap(),
            "[mqtt]\nbase_topic = \"roamba\"\n",
            "settings unchanged"
        );
        assert_eq!(
            fs::read_to_string(new.join("secrets").join("node-AB12.key")).unwrap(),
            SECRET
        );
        assert_eq!(
            fs::read(new.join("secrets").join("bonds.bin")).unwrap(),
            [0, 1, 2, 255]
        );
        assert!(new.join("logs").join("roamba-2026-12-16.log").is_file());
    }

    fn assert_no_secrets(report: &Report) {
        for (_, line) in &report.lines {
            assert!(!line.contains(SECRET), "{line}");
            assert!(!line.contains("base_topic"), "{line}");
        }
    }

    #[test]
    fn the_old_folder_is_renamed_and_made_private_again() {
        let (root, wanted) = bench("rename");
        let restricted = RefCell::new(Vec::new());
        let restrict = |dir: &Path| {
            restricted.borrow_mut().push(dir.to_owned());
            Ok(())
        };
        let hooks = Hooks {
            rename: &|a, b| fs::rename(a, b),
            restrict: &restrict,
        };
        let report = migrate(&wanted, &hooks).unwrap();
        assert_eq!(report.outcome, Outcome::Renamed);
        assert!(!wanted.old.exists());
        assert_moved_data(&wanted.new);
        assert_eq!(
            *restricted.borrow(),
            [wanted.new.join(""), wanted.new.join("secrets")],
            "the folder and its secrets, not a missing one"
        );
        assert_no_secrets(&report);
        // A second start finds nothing to do.
        assert_eq!(migrate(&wanted, &hooks).unwrap().outcome, Outcome::Nothing);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn when_both_exist_the_new_one_is_used_and_nothing_merged() {
        let (root, wanted) = bench("both");
        fs::create_dir_all(&wanted.new).unwrap();
        fs::write(wanted.new.join("config.toml"), "new").unwrap();
        let restrict = |_: &Path| -> Result<(), String> { panic!("nothing moved") };
        let hooks = Hooks {
            rename: &|_, _| panic!("nothing is renamed"),
            restrict: &restrict,
        };
        let report = migrate(&wanted, &hooks).unwrap();
        assert_eq!(report.outcome, Outcome::BothExist);
        assert_eq!(report.lines[0].0, Level::Warn);
        assert_eq!(
            fs::read_to_string(wanted.new.join("config.toml")).unwrap(),
            "new"
        );
        assert!(!wanted.new.join("secrets").exists(), "not merged");
        assert!(
            wanted.old.join("secrets").join("node-AB12.key").exists(),
            "old left"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_rename_copies_checks_and_keeps_the_old_folder_as_migrated() {
        let (root, wanted) = bench("copy");
        // The first rename (old -> new) fails as a locked file or another
        // volume would; the copy's own renames work.
        let calls = Cell::new(0);
        let rename = |a: &Path, b: &Path| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                Err(io::Error::other("the file is in use by another process"))
            } else {
                fs::rename(a, b)
            }
        };
        let restricted = Cell::new(0);
        let restrict = |_: &Path| {
            restricted.set(restricted.get() + 1);
            Ok(())
        };
        let hooks = Hooks {
            rename: &rename,
            restrict: &restrict,
        };
        let report = migrate(&wanted, &hooks).unwrap();
        let left = root.join("Roamba.migrated");
        assert_eq!(report.outcome, Outcome::Copied { left: left.clone() });
        assert_moved_data(&wanted.new);
        assert!(!wanted.old.exists());
        assert_eq!(
            fs::read_to_string(left.join("secrets").join("node-AB12.key")).unwrap(),
            SECRET
        );
        assert_eq!(restricted.get(), 2, "made private again after the copy");
        assert!(
            report
                .lines
                .iter()
                .any(|(_, l)| l.contains("copied 4 files (")),
            "{:?}",
            report.lines
        );
        assert_no_secrets(&report);
        let leftovers: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            leftovers.len(),
            2,
            "no temporary folder left: {leftovers:?}"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_old_folder_that_cant_be_renamed_at_all_gets_a_readme() {
        let (root, wanted) = bench("readme");
        let rename = |a: &Path, b: &Path| {
            if a.file_name() == wanted.old.file_name() {
                Err(io::Error::other("locked"))
            } else {
                fs::rename(a, b)
            }
        };
        let hooks = Hooks {
            rename: &rename,
            restrict: &|_| Ok(()),
        };
        let report = migrate(&wanted, &hooks).unwrap();
        assert_eq!(
            report.outcome,
            Outcome::Copied {
                left: wanted.old.clone()
            }
        );
        assert_moved_data(&wanted.new);
        let readme = fs::read_to_string(wanted.old.join(README_NAME)).unwrap();
        assert!(readme.contains(&wanted.new.display().to_string()));
        assert!(
            wanted.old.join("secrets").join("node-AB12.key").exists(),
            "never deleted"
        );
        assert_no_secrets(&report);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_copy_that_fails_changes_nothing() {
        let (root, wanted) = bench("fail");
        // Nothing can be renamed: the copy can't be put in place either.
        let hooks = Hooks {
            rename: &|_, _| Err(io::Error::other("access denied")),
            restrict: &|_| panic!("nothing moved"),
        };
        let e = migrate(&wanted, &hooks).unwrap_err();
        assert!(e.to_string().contains("access denied"), "{e}");
        assert!(!wanted.new.exists());
        let names: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            names,
            [std::ffi::OsString::from(OLD_NAME_WINDOWS)],
            "no copy left"
        );
        assert_moved_data(&wanted.old);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_to_move_without_an_old_folder() {
        let root = std::env::temp_dir().join(format!("roambt-migrate-none-{}", std::process::id()));
        let wanted = Move {
            old: root.join(OLD_NAME_UNIX),
            new: root.join(NEW_NAME_UNIX),
            private: Vec::new(),
            required: true,
        };
        let hooks = Hooks {
            rename: &|_, _| panic!("nothing to rename"),
            restrict: &|_| panic!("nothing moved"),
        };
        assert_eq!(migrate(&wanted, &hooks).unwrap().outcome, Outcome::Nothing);
        assert!(!root.exists(), "nothing made");
    }

    #[test]
    fn the_default_moves_are_the_old_folders() {
        for m in default_moves() {
            let (old, new) = (m.old.file_name().unwrap(), m.new.file_name().unwrap());
            if cfg!(windows) {
                assert_eq!((old, new), ("Roamba".as_ref(), "RoamBT".as_ref()));
            } else {
                assert_eq!((old, new), ("roamba".as_ref(), "roambt".as_ref()));
            }
            assert_eq!(m.old.parent(), m.new.parent());
        }
    }
}
