//! The tray's part of the rename to Blueteeth (docs/rename.md). Until
//! 2026-12-16 the project was called Roamba, and the folder the service
//! keeps its window token in (and the tray its first-run file) was
//! `%LOCALAPPDATA%\Roamba` (`~/.local/share/roamba` on Linux); the tray's
//! sign-in entry was the Run value "Roamba tray" (`roamba-tray.desktop`).
//!
//! - [`move_data_dir`] renames the old folder to the new name when only the
//!   old one exists. The service does the same at its start, with a
//!   checked copy when a rename isn't possible; the tray only renames.
//! - Until the folder has moved, [`pick_data_dir`] gives the old one, so
//!   the tray still finds the token and never makes an empty new folder
//!   that would stop the service from moving the old one.
//! - [`migrate_autostart`] moves the sign-in entry to the new name, keeping
//!   whether it was on.

// =============================================================================
// Imports
// =============================================================================

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

// =============================================================================
// Constants
// =============================================================================

/// The data folder's name now.
pub const DATA_NAME: &str = if cfg!(target_os = "windows") {
    "Blueteeth"
} else {
    "blueteeth"
};

/// The data folder's names before the renames, the last one first (kept to
/// find it).
pub const OLD_DATA_NAMES: [&str; 2] = if cfg!(target_os = "windows") {
    ["RoamBT", "Roamba"]
} else {
    ["roambt", "roamba"]
};

/// The XDG autostart entry's file names before the renames, likewise.
#[cfg(not(target_os = "windows"))]
pub const OLD_AUTOSTART_FILES: [&str; 2] = ["roambt-tray.desktop", "roamba-tray.desktop"];

// =============================================================================
// Types
// =============================================================================

/// What [`move_data_dir`] did.
#[derive(Debug)]
pub enum Moved {
    /// No old folder, or it has already moved.
    Nothing,
    /// Both exist: the new one is used (the service warns about it).
    BothExist,
    /// The old folder was renamed to the new name.
    Renamed,
    /// It couldn't be renamed; the service moves it when it starts.
    Failed(io::Error),
}

// =============================================================================
// Public API
// =============================================================================

/// The data folder under `base`: the new one, unless only the old one
/// exists (not moved yet), then the old one.
#[must_use]
pub fn pick_data_dir(base: &Path) -> PathBuf {
    let new = base.join(DATA_NAME);
    match old_data_dir(base) {
        Some(old) if fs::symlink_metadata(&new).is_err() => old,
        _ => new,
    }
}

/// The folder with the last old name there is one of.
fn old_data_dir(base: &Path) -> Option<PathBuf> {
    OLD_DATA_NAMES
        .iter()
        .map(|name| base.join(name))
        .find(|dir| is_dir(dir))
}

/// Renames the old data folder under `base` to the new name, when only the
/// old one exists.
#[must_use]
pub fn move_data_dir(base: &Path) -> Moved {
    let new = base.join(DATA_NAME);
    let Some(old) = old_data_dir(base) else {
        return Moved::Nothing;
    };
    if fs::symlink_metadata(&new).is_ok() {
        return Moved::BothExist;
    }
    match fs::rename(&old, &new) {
        Ok(()) => Moved::Renamed,
        Err(e) => Moved::Failed(e),
    }
}

/// Moves this user's data folder and sign-in entry from before the rename,
/// and removes the old notification name, logging what happened.
pub fn run() {
    if let Some(base) = crate::platform::data_base() {
        let old = old_data_dir(&base).unwrap_or_default();
        match move_data_dir(&base) {
            Moved::Nothing => {}
            Moved::BothExist => log::warn!(
                "rename: both {} and {} exist; using the new one",
                old.display(),
                base.join(DATA_NAME).display()
            ),
            Moved::Renamed => log::info!(
                "rename: moved {} to {}",
                old.display(),
                base.join(DATA_NAME).display()
            ),
            Moved::Failed(e) => log::info!(
                "rename: can't rename {} yet ({e}); using it until the service moves it",
                old.display()
            ),
        }
    }
    match crate::platform::migrate_autostart() {
        Ok(true) => log::info!("rename: moved the sign-in entry to its new name"),
        Ok(false) => {}
        Err(e) => log::warn!("rename: can't move the sign-in entry to its new name: {e}"),
    }
    if crate::platform::remove_old_app_id() {
        log::info!("rename: removed the old notification name");
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn is_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    fn base(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "blueteeth-tray-rename-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_old_folder_is_used_until_it_moves() {
        let base = base("pick");
        assert_eq!(
            pick_data_dir(&base),
            base.join(DATA_NAME),
            "neither: the new one"
        );
        fs::create_dir(base.join(OLD_DATA_NAMES[0])).unwrap();
        fs::write(base.join(OLD_DATA_NAMES[0]).join("window-token"), "abc\n").unwrap();
        assert_eq!(
            pick_data_dir(&base),
            base.join(OLD_DATA_NAMES[0]),
            "not moved yet"
        );
        assert!(matches!(move_data_dir(&base), Moved::Renamed));
        assert_eq!(pick_data_dir(&base), base.join(DATA_NAME));
        assert_eq!(
            fs::read_to_string(base.join(DATA_NAME).join("window-token")).unwrap(),
            "abc\n"
        );
        assert!(matches!(move_data_dir(&base), Moved::Nothing));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn when_both_exist_nothing_moves() {
        let base = base("both");
        fs::create_dir(base.join(OLD_DATA_NAMES[0])).unwrap();
        fs::create_dir(base.join(DATA_NAME)).unwrap();
        assert!(matches!(move_data_dir(&base), Moved::BothExist));
        assert!(base.join(OLD_DATA_NAMES[0]).is_dir());
        assert_eq!(pick_data_dir(&base), base.join(DATA_NAME));
        fs::remove_dir_all(&base).unwrap();
    }
}
