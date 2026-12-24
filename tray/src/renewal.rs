//! Going on as the new version once this program's file has been replaced.
//!
//! "Check now and upgrade" in the window installs a new Blueteeth from the
//! service (docs/releases.md), which has no way to start a program in the
//! session of whoever is signed in, and must not: the tray is that person's
//! own. So the setup leaves the running tray alone and puts the new one in
//! its place, and the tray, seeing that, starts the new one and ends. The
//! Linux packages replace the file the same way.

// =============================================================================
// Imports
// =============================================================================

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

// =============================================================================
// Constants
// =============================================================================

/// Set for the tray that takes over: it goes on, rather than starts, so it
/// doesn't open the window. A variable, as an older tray (put back by hand)
/// would refuse an argument it doesn't know.
pub const RENEWED_VAR: &str = "BLUETEETH_TRAY_RENEWED";

// =============================================================================
// Types
// =============================================================================

/// What tells one version of the file from another.
type Mark = (u64, Option<SystemTime>);

/// Watches this program's own file.
#[derive(Debug)]
pub struct Renewal {
    exe: PathBuf,
    running: Mark,
    /// Another file seen there at the last look.
    seen: Option<Mark>,
}

// =============================================================================
// Public API
// =============================================================================

impl Renewal {
    /// Watches the program that is running; `None` if its file can't be
    /// found. To be made as the tray starts: afterwards, the system may say
    /// the file is where it was moved to.
    #[must_use]
    pub fn of_this_program() -> Option<Self> {
        Self::of(&std::env::current_exe().ok()?)
    }

    fn of(exe: &Path) -> Option<Self> {
        Some(Self {
            exe: exe.to_owned(),
            running: mark(exe)?,
            seen: None,
        })
    }

    /// Whether another file is in its place now, and was the same at the
    /// last look, so it is complete.
    pub fn due(&mut self) -> bool {
        let there = mark(&self.exe).filter(|mark| *mark != self.running);
        let due = there.is_some() && there == self.seen;
        self.seen = there;
        due
    }
}

// =============================================================================
// Helpers
// =============================================================================

fn mark(file: &Path) -> Option<Mark> {
    let meta = fs::metadata(file).ok().filter(fs::Metadata::is_file)?;
    Some((meta.len(), meta.modified().ok()))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn a_replaced_program_is_noticed_once_it_is_complete() {
        let dir = std::env::temp_dir().join(format!("blueteeth-renewal-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("tray");
        fs::write(&exe, "old").unwrap();
        let mut renewal = Renewal::of(&exe).unwrap();
        assert!(!renewal.due());
        assert!(!renewal.due());
        // Moved aside, as the setup does: nothing to start yet.
        fs::rename(&exe, dir.join("tray.old")).unwrap();
        assert!(!renewal.due());
        // The new one, still being written, then complete.
        fs::write(&exe, "new v").unwrap();
        assert!(!renewal.due());
        fs::write(&exe, "new version").unwrap();
        assert!(!renewal.due());
        assert!(renewal.due());
        // The old one put back: nothing to do.
        fs::remove_file(&exe).unwrap();
        fs::rename(dir.join("tray.old"), &exe).unwrap();
        assert!(!renewal.due());
        assert!(!renewal.due());
        fs::remove_dir_all(&dir).unwrap();
    }
}
