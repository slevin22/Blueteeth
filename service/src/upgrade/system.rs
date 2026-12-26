//! How this computer installs an upgrade ([`super`]): whether it can, what
//! it needs, and the hand-over to what replaces the service.
//!
//! - **Windows**: the setup, started silently by the service (LocalSystem)
//!   from its private data folder. The setup outlives the service, which it
//!   stops, replaces and starts again (`/SELFUPGRADE` in
//!   packaging/windows/blueteeth.iss).
//! - **Linux**: the package, through `blueteeth-upgrade.service`, which runs
//!   as root and checks everything again itself (`super::install`). The
//!   polkit rule lets the service's user start that unit and nothing else.

// =============================================================================
// Imports
// =============================================================================

use std::path::PathBuf;

use crate::updates::{self, Installer};

// =============================================================================
// Constants
// =============================================================================

/// The unit that installs an upgrade as root on Linux.
pub const UNIT: &str = "blueteeth-upgrade.service";
/// Where the packaged Linux service leaves the download for that unit.
pub const LINUX_FOLDER: &str = "/var/lib/blueteeth/upgrade";
/// The download's name there, whichever kind of package it is.
pub const PACKAGE_FILE: &str = "package";
/// Where that unit writes how it went ([`Outcome`]); only root can.
pub const RESULT: &str = "/run/blueteeth-upgrade/result.json";
/// A further release key the computer's administrator trusts (Linux; for
/// own builds, docs/releases.md). Used only if only root can change it.
pub const EXTRA_KEY: &str = "/etc/blueteeth/release-key.pub";

// =============================================================================
// Types
// =============================================================================

/// A downloaded and checked installer.
#[derive(Debug, Clone)]
pub struct Files {
    /// The download folder, private to this service.
    pub folder: PathBuf,
    /// The installer in it.
    pub installer: PathBuf,
    /// What it has to be.
    pub expected: Installer,
}

/// What installs an upgrade on a computer.
pub trait System: Send + Sync {
    /// Why this server can't upgrade itself; `None` if it can.
    fn obstacle(&self) -> Option<String>;
    /// The name of its installer in the manifest.
    fn installer(&self) -> &'static str;
    /// What to call the download.
    fn installer_file(&self) -> &'static str;
    /// The folder for the download, private to this service.
    fn folder(&self) -> Option<PathBuf>;
    /// Installs `files`. Normally the service is stopped meanwhile and this
    /// doesn't return.
    ///
    /// # Errors
    /// Why it wasn't installed, a sentence.
    fn install(&self, files: &Files) -> Result<(), String>;
    /// Why the install begun at `at` (seconds since 1970) failed, after a
    /// restart, if that is known.
    fn why_failed(&self, at: u64) -> Option<String>;
}

/// How the root part went, for the service.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
    /// When it ended, seconds since 1970.
    pub at: u64,
    /// Why it failed; `None` if it didn't.
    pub error: Option<String>,
}

// =============================================================================
// Public API
// =============================================================================

/// The keys an installer has to be signed with: the one built in and, on
/// Linux, the administrator's ([`EXTRA_KEY`]). Never this PC's own release
/// key, which the daily check also takes: on Linux the service's user could
/// change that one.
#[must_use]
pub fn install_keys() -> Vec<[u8; 65]> {
    let mut keys: Vec<[u8; 65]> = updates::embedded_key().into_iter().collect();
    keys.extend(extra_key());
    keys
}

#[cfg(windows)]
pub use windows::This;

#[cfg(target_os = "linux")]
pub use linux::{package_kind, This};

#[cfg(target_os = "linux")]
pub(crate) use linux::extra_key;

/// Only Linux has one.
#[cfg(not(target_os = "linux"))]
pub(crate) fn extra_key() -> Option<[u8; 65]> {
    None
}

// =============================================================================
// Windows
// =============================================================================

#[cfg(any(windows, test))]
mod setup_line {
    use std::ffi::OsString;
    use std::path::Path;

    /// The setup's arguments: no pages, questions or restart of Windows, and
    /// `/SELFUPGRADE`, which leaves alone what needs somebody at the PC.
    /// The role, folder and firewall rule stay as they are.
    pub fn arguments(log: &Path) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = [
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/SP-",
            "/NOCANCEL",
            "/NORESTARTAPPLICATIONS",
            "/SELFUPGRADE=1",
        ]
        .map(OsString::from)
        .into();
        let mut to = OsString::from("/LOG=");
        to.push(log);
        arguments.push(to);
        arguments
    }
}

#[cfg(windows)]
mod windows {
    use std::fs::{self, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use log::info;

    use super::{setup_line, Files, System};
    use crate::wake::CREATE_NO_WINDOW;
    use crate::{private_files, updates, winservice};

    /// `FILE_SHARE_READ`: nobody else may write or delete it meanwhile.
    const SHARE_READ: u32 = 1;
    /// The setup's log, in the data folder.
    const LOG: &str = "upgrade-setup.log";

    /// This PC.
    #[derive(Debug, Default)]
    pub struct This;

    impl System for This {
        fn obstacle(&self) -> Option<String> {
            if !winservice::as_service() {
                return Some("Blueteeth doesn't run as the Windows service here".into());
            }
            let installed = std::env::current_exe()
                .ok()
                .is_some_and(|exe| exe.with_file_name("unins000.exe").is_file());
            if !installed {
                return Some("Blueteeth wasn't installed with its setup here".into());
            }
            if !private_files::folder_protected() {
                return Some(
                    "Blueteeth's data folder isn't protected from other users of this PC".into(),
                );
            }
            None
        }

        fn installer(&self) -> &'static str {
            updates::WINDOWS
        }

        fn installer_file(&self) -> &'static str {
            "setup.exe"
        }

        fn folder(&self) -> Option<PathBuf> {
            Some(private_files::data_folder()?.join("upgrade"))
        }

        fn install(&self, files: &Files) -> Result<(), String> {
            let why = |e: std::io::Error| format!("Can't start the setup: {e}");
            // Checked once more through a handle that keeps it as it is until
            // the setup runs.
            let mut held = OpenOptions::new()
                .read(true)
                .share_mode(SHARE_READ)
                .open(&files.installer)
                .map_err(why)?;
            crate::upgrade::check_open(&mut held, &files.expected)?;
            // The setup unpacks itself into the temporary folder: a private one.
            let temporary = files.folder.join("tmp");
            private_files::create_dir(&temporary).map_err(why)?;
            let log = log_file().ok_or("There is no folder for the setup's log")?;
            let _ = fs::remove_file(&log);
            let mut setup = Command::new(&files.installer)
                .args(setup_line::arguments(&log))
                .current_dir(&files.folder)
                .env("TEMP", &temporary)
                .env("TMP", &temporary)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(why)?;
            drop(held);
            info!(
                "upgrade: the setup is running; its log is {}",
                log.display()
            );
            // It stops this service, so this only ends if it doesn't get there.
            let status = setup.wait().map_err(why)?;
            if status.success() {
                Ok(())
            } else {
                Err(format!(
                    "The setup didn't finish ({status}). Its log is {}",
                    log.display()
                ))
            }
        }

        fn why_failed(&self, _: u64) -> Option<String> {
            let log = log_file().filter(|log| log.is_file())?;
            Some(format!(
                "The setup didn't finish. Its log is {}",
                log.display()
            ))
        }
    }

    fn log_file() -> Option<PathBuf> {
        Some(private_files::data_folder()?.join(LOG))
    }
}

// =============================================================================
// Linux
// =============================================================================

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{Files, Outcome, System, EXTRA_KEY, LINUX_FOLDER, PACKAGE_FILE, RESULT, UNIT};
    use crate::{linux_attach, signing, updates};

    /// Where the package puts the service.
    const PROGRAM: &str = "/usr/bin/blueteeth-service";
    /// Where it puts [`UNIT`].
    const UNITS: &str = "/usr/lib/systemd/system";

    /// This computer.
    #[derive(Debug, Default)]
    pub struct This;

    impl System for This {
        fn obstacle(&self) -> Option<String> {
            let packaged = std::env::current_exe().is_ok_and(|exe| exe == Path::new(PROGRAM))
                && package_kind().is_some();
            if !packaged {
                return Some("Blueteeth wasn't installed from its .deb or .rpm here".into());
            }
            if Path::new("/run/ostree-booted").exists() {
                return Some(
                    "This system's programs are updated all together (rpm-ostree), not one by one"
                        .into(),
                );
            }
            let own_folder = Path::new(LINUX_FOLDER).parent();
            let home = std::env::var_os("HOME").map(PathBuf::from);
            if home.as_deref() != own_folder || !Path::new(UNITS).join(UNIT).is_file() {
                return Some("Blueteeth doesn't run as the system service here".into());
            }
            None
        }

        fn installer(&self) -> &'static str {
            package_kind().unwrap_or(updates::RPM)
        }

        fn installer_file(&self) -> &'static str {
            PACKAGE_FILE
        }

        fn folder(&self) -> Option<PathBuf> {
            Some(LINUX_FOLDER.into())
        }

        fn install(&self, _: &Files) -> Result<(), String> {
            let begun = crate::upgrade::now();
            // Returns when the unit is done, unless the service is restarted
            // first, as it should be.
            linux_attach::systemctl("start", UNIT).map_err(|e| self.why_failed(begun).unwrap_or(e))
        }

        fn why_failed(&self, at: u64) -> Option<String> {
            let text = fs::read_to_string(RESULT).ok()?;
            let outcome: Outcome = serde_json::from_str(&text).ok()?;
            outcome.error.filter(|_| outcome.at >= at)
        }
    }

    /// Which kind of package Blueteeth is installed from here, as the
    /// manifest names it; `None` if from none.
    #[must_use]
    pub fn package_kind() -> Option<&'static str> {
        let says = |program: &str, args: &[&str]| {
            Command::new(crate::attach_driver::linux_tool(program))
                .args(args)
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        if says("rpm", &["-q", "blueteeth"]).is_some() {
            return Some(updates::RPM);
        }
        says(
            "dpkg-query",
            &["-W", "-f", "${db:Status-Status}", "blueteeth"],
        )
        .filter(|status| status == "installed")
        .map(|_| updates::DEB)
    }

    /// The administrator's own release key, if there is one that only root
    /// can change.
    pub(crate) fn extra_key() -> Option<[u8; 65]> {
        let file = Path::new(EXTRA_KEY);
        let only_root = |path: &Path| {
            fs::symlink_metadata(path)
                .is_ok_and(|m| !m.is_symlink() && m.uid() == 0 && m.mode() & 0o022 == 0)
        };
        if !file.is_file() || !only_root(file) || !file.parent().is_some_and(only_root) {
            return None;
        }
        signing::parse_public(&fs::read_to_string(file).ok()?)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::path::Path;

    fn packaging(file: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../packaging")
            .join(file);
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn the_setup_runs_without_anybody_there() {
        let log = Path::new("C:\\ProgramData\\Blueteeth\\upgrade-setup.log");
        let line = setup_line::arguments(log);
        for needed in [
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/SELFUPGRADE=1",
            "/LOG=C:\\ProgramData\\Blueteeth\\upgrade-setup.log",
        ] {
            assert!(line.iter().any(|a| a == needed), "{needed}");
        }
        // The role and the tasks aren't this service's to choose.
        for never in ["/ROLE", "/TASKS", "/MERGETASKS", "/DIR"] {
            assert!(!line
                .iter()
                .any(|a| a.to_string_lossy().to_uppercase().starts_with(never)));
        }
        // The setup knows the switch.
        assert!(packaging("windows/blueteeth.iss").contains("{param:SELFUPGRADE|0}"));
    }

    #[test]
    fn the_linux_unit_and_rule_are_the_ones_the_service_asks_for() {
        let unit = packaging("linux/blueteeth-upgrade.service");
        assert!(unit.contains("ExecStart=/usr/bin/blueteeth-service --install-upgrade\n"));
        assert!(unit.contains("CacheDirectory=blueteeth-upgrade\n"));
        assert!(unit.contains("RuntimeDirectory=blueteeth-upgrade\n"));
        let rule = packaging("linux/50-blueteeth-upgrade.rules");
        assert!(rule.contains(&format!("action.lookup(\"unit\") === \"{UNIT}\"")));
        assert!(rule.contains("action.lookup(\"verb\") === \"start\""));
        assert!(rule.contains("subject.user === \"blueteeth\""));
        let service = packaging("linux/blueteeth.service");
        assert!(service.contains("Environment=HOME=/var/lib/blueteeth\n"));
        assert!(LINUX_FOLDER.starts_with("/var/lib/blueteeth/"));
        assert!(RESULT.starts_with("/run/blueteeth-upgrade/"));
    }

    #[test]
    fn an_upgrade_isnt_trusted_for_this_pcs_own_release_key() {
        let keys = install_keys();
        assert_eq!(keys.first().copied(), updates::embedded_key());
        assert!(keys.len() <= 2);
    }
}
