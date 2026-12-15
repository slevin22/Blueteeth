//! The few operating-system calls the tray makes, behind `cfg` (standards
//! §2.3). They run Windows' own programs rather than calling Windows
//! directly, so no unsafe code is needed.

// =============================================================================
// Imports
// =============================================================================

use std::io;
use std::process::{Command, Stdio};

// =============================================================================
// Constants
// =============================================================================

/// Where Windows keeps the programs started at sign-in, for this user only.
#[cfg(target_os = "windows")]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// The tray's entry under [`RUN_KEY`].
#[cfg(target_os = "windows")]
const RUN_VALUE: &str = "BT Roam tray";

// =============================================================================
// Public API
// =============================================================================

/// Opens a web address in the default browser.
///
/// # Errors
///
/// If the browser couldn't be started.
pub fn open_url(url: &str) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer.exe");
    #[cfg(not(target_os = "windows"))]
    let mut command = Command::new("xdg-open");
    // explorer.exe returns an error code even when it worked, so only a
    // failure to start counts.
    command.arg(url).spawn().map(drop)
}

/// Whether the tray starts at sign-in.
#[must_use]
pub fn autostart_enabled() -> bool {
    #[cfg(target_os = "windows")]
    {
        Command::new("reg.exe")
            .args(["query", RUN_KEY, "/v", RUN_VALUE])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Makes the tray start at sign-in, or stops it doing so. Only this user's
/// sign-in is affected; no admin rights are needed.
///
/// # Errors
///
/// If the setting couldn't be changed, or (outside Windows) isn't supported.
pub fn set_autostart(enabled: bool) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("reg.exe");
        if enabled {
            let exe = std::env::current_exe()?;
            let quoted = format!("\"{}\"", exe.display());
            command.args([
                "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &quoted, "/f",
            ]);
        } else {
            command.args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]);
        }
        let status = command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("reg.exe failed ({status})")))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only on Windows for now",
        ))
    }
}
