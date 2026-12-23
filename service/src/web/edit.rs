//! Changing the settings: one way to edit them, save them and have them
//! applied, for every part of the service that does.
//!
//! **If they can't be saved, nothing changes**, and whoever asked is told: a
//! change that worked until the next restart would be worse than one that
//! plainly failed. [`Shared::edit_settings_anyway`] is for the few changes
//! that follow from something that has happened already.

// =============================================================================
// Imports
// =============================================================================

use log::warn;

use super::pairing::Refused;
use super::settings::{Config, SettingsError};
use super::Shared;

// =============================================================================
// Types
// =============================================================================

/// An edit that was made: what it answered, and the settings on each side.
#[derive(Debug)]
pub struct Edited<T> {
    /// What the edit returned.
    pub value: T,
    /// The settings before it.
    pub before: Config,
    /// The settings after it.
    pub after: Config,
}

/// Why the settings are as they were.
#[derive(Debug)]
pub enum EditError {
    /// The edit itself was refused.
    Refused(SettingsError),
    /// They couldn't be saved.
    NotSaved(SettingsError),
}

impl From<EditError> for Refused {
    fn from(e: EditError) -> Self {
        match e {
            EditError::Refused(e) => Self {
                status: 400,
                text: e.to_string(),
            },
            EditError::NotSaved(e) => Self {
                status: 500,
                text: format!("couldn't save the settings: {e}"),
            },
        }
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// Changes the settings with `edit`, saves them, and has the parts that
    /// follow the settings follow them ([`Shared::player_rules_changed`]).
    /// An edit that changes nothing writes nothing.
    ///
    /// The settings stay locked from the edit to the save, so two edits at
    /// once are both kept; `edit` must not lock anything itself.
    ///
    /// # Errors
    /// [`EditError`]; nothing changed then.
    pub fn edit_settings<T>(
        &self,
        edit: impl FnOnce(&mut Config) -> Result<T, SettingsError>,
    ) -> Result<Edited<T>, EditError> {
        self.edit(edit, false)
    }

    /// [`Self::edit_settings`] for a change that has to hold even if it can't
    /// be saved: it's kept until the service stops, and saved with the next
    /// change that can be.
    pub fn edit_settings_anyway(&self, edit: impl FnOnce(&mut Config)) {
        let edit = |config: &mut Config| {
            edit(config);
            Ok(())
        };
        let _ = self.edit(edit, true); // neither refused nor given up
    }

    fn edit<T>(
        &self,
        edit: impl FnOnce(&mut Config) -> Result<T, SettingsError>,
        anyway: bool,
    ) -> Result<Edited<T>, EditError> {
        let mut config = self.config();
        let mut after = config.clone();
        let value = edit(&mut after).map_err(EditError::Refused)?;
        if after == *config {
            let before = after.clone();
            return Ok(Edited {
                value,
                before,
                after,
            });
        }
        if let Some(path) = &self.config_path {
            if let Err(e) = after.save(path) {
                warn!("can't save {}: {e}", path.display());
                if !anyway {
                    return Err(EditError::NotSaved(e));
                }
            }
        }
        let before = std::mem::replace(&mut *config, after.clone());
        self.player_rules_changed(&config);
        self.state_changed();
        Ok(Edited {
            value,
            before,
            after,
        })
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Settings kept in a folder of their own, and that folder.
    fn kept(name: &str) -> (Shared, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("blueteeth-edit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Shared::new(
            Config::default(),
            Some(dir.join("config.toml")),
            Arc::default(),
        );
        (shared, dir)
    }

    fn rename(config: &mut Config) {
        config.set_node_name("N1", Some("Den"));
    }

    #[test]
    fn an_edit_is_saved_and_one_that_changes_nothing_isnt() {
        let (shared, dir) = kept("saved");
        let path = dir.join("config.toml");
        let same = shared.edit_settings(|_| Ok(7)).unwrap();
        assert_eq!(same.value, 7);
        assert!(!path.exists(), "nothing to write");
        let edited = shared
            .edit_settings(|c| {
                rename(c);
                Ok(())
            })
            .unwrap();
        assert_eq!(edited.before.node_name("N1"), None);
        assert_eq!(edited.after.node_name("N1").as_deref(), Some("Den"));
        assert_eq!(Config::load(&path).unwrap(), *shared.config());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_changes_if_it_cant_be_saved_unless_it_has_to_hold() {
        let (shared, dir) = kept("unsaved");
        // A folder in the file's place.
        std::fs::create_dir_all(dir.join("config.toml")).unwrap();
        let failed = shared.edit_settings(|c| {
            rename(c);
            Ok(())
        });
        let refused = Refused::from(failed.unwrap_err());
        assert_eq!(refused.status, 500);
        assert_eq!(shared.config().node_name("N1"), None);
        shared.edit_settings_anyway(rename);
        assert_eq!(shared.config().node_name("N1").as_deref(), Some("Den"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_edit_changes_nothing() {
        let (shared, dir) = kept("refused");
        let failed = shared.edit_settings(|c| {
            rename(c);
            c.patch_settings(&serde_json::json!({"players": {"slots": 99}}))
        });
        assert_eq!(Refused::from(failed.unwrap_err()).status, 400);
        assert_eq!(*shared.config(), Config::default());
        assert!(!dir.exists());
    }
}
