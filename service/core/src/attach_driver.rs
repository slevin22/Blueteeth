//! Whether this PC has what turns Blueteeth's exported devices into USB
//! devices: usbip-win2 on Windows, the kernel's `vhci-hcd` and the `usbip`
//! tool on Linux. Home shows it ([`ready`]); attaching doesn't depend on it.

// =============================================================================
// Imports
// =============================================================================

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

// =============================================================================
// Constants
// =============================================================================

/// usbip-win2's command-line tool, where its installer puts it. Override
/// with the `BLUETEETH_USBIP` environment variable, a full path. The Windows
/// service gets its variables from the system's own, which only administrators
/// can set; run as a program, it has the rights of whoever set it.
const WINDOWS_TOOL: &str = r"C:\Program Files\USBip\usbip.exe";

/// Where Linux distributions put `usbip` (Fedora and Ubuntu, Debian) and their
/// other programs: root's own folders, in the order they are looked through.
const LINUX_TOOL_DIRS: [&str; 4] = ["/usr/bin", "/usr/sbin", "/bin", "/sbin"];

/// The virtual USB controller's folder, there while `vhci-hcd` is loaded.
const LINUX_CONTROLLER: &str = "/sys/devices/platform/vhci_hcd.0";

/// The state is built about once a second for every window; what is
/// installed changes far less often.
const CHECK_EVERY: Duration = Duration::from_secs(10);

/// The first usbip-win2 that carries sound safely: those before it can stop
/// Windows with a blue screen (its issue 181).
const SOUND_SINCE: [u32; 4] = [0, 9, 8, 0];

/// This system's name, as the window shows it.
pub const SYSTEM: &str = if cfg!(windows) { "Windows" } else { "Linux" };

// =============================================================================
// Helpers
// =============================================================================

/// Whether a Linux PC can attach: `usbip` in one of `dirs`, and the
/// controller loaded, or listed in `modules` (`modules.dep`) so that the
/// attach helper can load it.
fn linux_ready(dirs: &[&Path], controller: &Path, modules: Option<&str>) -> bool {
    dirs.iter().any(|dir| dir.join("usbip").is_file())
        && (controller.exists() || modules.is_some_and(|m| m.contains("vhci-hcd.ko")))
}

/// The running kernel's `modules.dep`.
fn linux_modules() -> Option<String> {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    std::fs::read_to_string(format!("/lib/modules/{}/modules.dep", release.trim())).ok()
}

/// `0.9.8.1` as numbers; what is missing counts as 0.
fn version(text: &str) -> Option<[u32; 4]> {
    let word = text.split_whitespace().last()?;
    let mut parts = [0; 4];
    for (at, part) in word.trim_start_matches('v').split('.').enumerate() {
        *parts.get_mut(at)? = part.parse().ok()?;
    }
    Some(parts)
}

fn check() -> bool {
    if cfg!(windows) {
        return windows_tool().is_file();
    }
    let controller = Path::new(LINUX_CONTROLLER);
    let modules = if controller.exists() {
        None
    } else {
        linux_modules()
    };
    linux_ready(
        &LINUX_TOOL_DIRS.map(Path::new),
        controller,
        modules.as_deref(),
    )
}

// =============================================================================
// Public API
// =============================================================================

/// usbip-win2's tool: `BLUETEETH_USBIP`, else where its installer puts it.
#[must_use]
pub fn windows_tool() -> PathBuf {
    std::env::var_os("BLUETEETH_USBIP")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(WINDOWS_TOOL))
}

/// The Linux program `name` by its full path, whatever `PATH` says: in the
/// first of the system's folders that has it, else as if in `/usr/bin`, for
/// the error that it isn't there.
#[must_use]
pub fn linux_tool(name: &str) -> PathBuf {
    LINUX_TOOL_DIRS
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| Path::new(LINUX_TOOL_DIRS[0]).join(name))
}

/// Whether devices can be attached on this PC, checked at most every
/// [`CHECK_EVERY`].
#[must_use]
pub fn ready() -> bool {
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    match *last {
        Some((at, ready)) if at.elapsed() < CHECK_EVERY => ready,
        _ => {
            let ready = check();
            *last = Some((Instant::now(), ready));
            ready
        }
    }
}

/// Whether the driver carries sound: Linux's does, usbip-win2's since
/// [`SOUND_SINCE`]. Asks its tool once: a new version comes with a restart.
#[must_use]
pub fn carries_sound() -> bool {
    static CARRIES: OnceLock<bool> = OnceLock::new();
    if !cfg!(windows) {
        return true;
    }
    if !ready() {
        return false; // not for good: it may be installed meanwhile
    }
    *CARRIES.get_or_init(|| {
        let output = Command::new(windows_tool()).arg("--version").output();
        output.is_ok_and(|o| {
            version(&String::from_utf8_lossy(&o.stdout)).is_some_and(|v| v >= SOUND_SINCE)
        })
    })
}

/// Whether a device with a microphone may be attached here. Not on Windows:
/// usbip-win2 crashes the PC when a program records from one (its issue 209,
/// seen with 0.9.8.1; mended after that, in no release yet, 2027-01-02).
/// Once one has it, this asks for its version as [`carries_sound`] does.
#[must_use]
pub fn carries_microphone() -> bool {
    !cfg!(windows)
}

/// Why not, for whoever turns one on.
pub const NO_MICROPHONE: &str = "Microphones are blocked on Windows: a fault in its USB/IP driver \
     (usbip-win2) can crash the PC while one is in use";

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn versions_are_read_and_compared() {
        assert_eq!(version("0.9.8.1\r\n"), Some([0, 9, 8, 1]));
        assert_eq!(version("usbip v0.9.7"), Some([0, 9, 7, 0]));
        assert!(version("0.9.7.9") < Some(SOUND_SINCE));
        assert!(version("1.0") > Some(SOUND_SINCE));
        assert_eq!(version(""), None);
        assert_eq!(version("what"), None);
    }

    #[test]
    fn linux_needs_the_tool_and_the_kernel_module() {
        let dir = std::env::temp_dir().join(format!("blueteeth-driver-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        let controller = dir.join("vhci_hcd.0");
        fs::create_dir_all(&bin).unwrap();
        let listed = Some("kernel/drivers/usb/usbip/vhci-hcd.ko.xz: kernel/a.ko\n");

        assert!(!linux_ready(&[&bin], &controller, listed), "no tool");
        fs::write(bin.join("usbip"), "").unwrap();
        assert!(!linux_ready(&[&bin], &controller, None), "no module");
        assert!(linux_ready(&[&bin], &controller, listed), "can be loaded");
        fs::create_dir_all(&controller).unwrap();
        assert!(linux_ready(&[&bin], &controller, None), "loaded");
        let _ = fs::remove_dir_all(&dir);
    }
}
