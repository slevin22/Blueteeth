//! The few operating-system calls the tray makes, behind `cfg` (standards
//! §2.3). They run Windows' own programs rather than calling Windows
//! directly, so no unsafe code is needed. Notifications are Windows toasts
//! shown by Windows PowerShell (part of Windows), which reaches the toast
//! API with no extra crate.

// =============================================================================
// Imports
// =============================================================================

use std::io;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
#[cfg(target_os = "windows")]
use std::sync::OnceLock;

// =============================================================================
// Constants
// =============================================================================

/// Where Windows keeps the programs started at sign-in, for this user only.
#[cfg(target_os = "windows")]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// The tray's entry under [`RUN_KEY`].
#[cfg(target_os = "windows")]
const RUN_VALUE: &str = "Roamba tray";

/// The name notifications are shown under. Windows shows toasts only for a
/// known app ID; an unpackaged program makes one known by naming it here,
/// for this user only.
#[cfg(target_os = "windows")]
const APP_ID: &str = "Roamba.Tray";

/// Where [`APP_ID`] is described to Windows.
#[cfg(target_os = "windows")]
const APP_ID_KEY: &str = r"HKCU\Software\Classes\AppUserModelId\Roamba.Tray";

/// Starts a console program without a console window flashing up.
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Shows one toast whose two lines come from the environment, so nothing
/// the service sent is ever part of the script itself. `{APP_ID}` is
/// replaced before use.
#[cfg(target_os = "windows")]
const TOAST_SCRIPT: &str = "$ErrorActionPreference = 'Stop'; \
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]; \
$xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$lines = $xml.GetElementsByTagName('text'); \
[void]$lines.Item(0).AppendChild($xml.CreateTextNode($env:ROAMBA_TOAST_TITLE)); \
[void]$lines.Item(1).AppendChild($xml.CreateTextNode($env:ROAMBA_TOAST_BODY)); \
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml); \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{APP_ID}').Show($toast)";

// =============================================================================
// Public API
// =============================================================================

/// Where Microsoft Edge may be, given the `ProgramFiles(x86)` and
/// `ProgramFiles` folders, in the order to try them.
#[must_use]
pub fn edge_candidates(
    program_files_x86: Option<&str>,
    program_files: Option<&str>,
) -> Vec<PathBuf> {
    [program_files_x86, program_files]
        .into_iter()
        .flatten()
        .filter(|dir| !dir.is_empty())
        .map(|dir| {
            PathBuf::from(dir)
                .join("Microsoft")
                .join("Edge")
                .join("Application")
                .join("msedge.exe")
        })
        .collect()
}

/// Opens a web address in an app-style window (Edge with `--app`) when
/// Edge is installed, otherwise in the default browser.
///
/// The window's address carries its token after the `#`
/// ([`crate::client::page_address`]), so it is on this browser process's
/// command line, which this user's other programs (and administrators) can
/// read; no other way to hand Edge an address exists. The page takes it out
/// of the address at once, and the service makes a new token each start.
///
/// # Errors
///
/// If neither could be started.
pub fn open_app_window(url: &str) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let x86 = std::env::var("ProgramFiles(x86)").ok();
        let native = std::env::var("ProgramFiles").ok();
        let edge = edge_candidates(x86.as_deref(), native.as_deref())
            .into_iter()
            .find(|path| path.is_file());
        if let Some(edge) = edge {
            if Command::new(edge)
                .arg(format!("--app={url}"))
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        }
    }
    open_url(url)
}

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

/// Names the tray's app ID for Windows (once per run), so its toasts show
/// as "Roamba". Only this user's settings are touched.
#[cfg(target_os = "windows")]
fn register_app_id() -> bool {
    static DONE: OnceLock<bool> = OnceLock::new();
    *DONE.get_or_init(|| {
        Command::new("reg.exe")
            .args([
                "add",
                APP_ID_KEY,
                "/v",
                "DisplayName",
                "/t",
                "REG_SZ",
                "/d",
                "Roamba",
                "/f",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// Shows a notification with a title and a line of text. Returns once it
/// has been handed on; it appears a moment later.
///
/// # Errors
///
/// If it couldn't be handed on, or (outside Windows) isn't supported.
pub fn show_notification(title: &str, body: &str) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        if !register_app_id() {
            return Err(io::Error::other("couldn't register the notification name"));
        }
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let powershell = PathBuf::from(windows)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        Command::new(powershell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &TOAST_SCRIPT.replace("{APP_ID}", APP_ID),
            ])
            .env("ROAMBA_TOAST_TITLE", title)
            .env("ROAMBA_TOAST_BODY", body)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(drop)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (title, body);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only on Windows for now",
        ))
    }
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

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_is_looked_for_in_both_program_files_folders() {
        let found = edge_candidates(Some("x86"), Some("pf"));
        assert_eq!(found.len(), 2);
        assert!(found[0].starts_with("x86"));
        assert!(found[1].starts_with("pf"));
        assert!(found[0].ends_with("msedge.exe"));
        assert_eq!(edge_candidates(None, Some("")), Vec::<PathBuf>::new());
    }
}
