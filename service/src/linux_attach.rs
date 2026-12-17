//! Attaching virtual devices on Linux (docs/packaging.md, "Linux: attaching
//! without root"), the counterpart of usbip-win2 on Windows.
//!
//! The kernel's `vhci-hcd` takes a device only from root, and the service
//! runs as the signed-in user. So the packages ship one systemd template
//! unit, `blueteeth-usbip@<port>-<busid>.service`, whose only command is
//! `usbip --tcp-port <port> attach -r 127.0.0.1 -b <busid>` (and, on stop,
//! the detach of that same device): the address is fixed in the unit, so it
//! can only ever attach from a USB/IP server on this computer (the
//! service's own, on `advanced.usbip_port`). A polkit rule lets the active
//! local user start and stop instances of that one unit without a
//! password. The service only asks systemd: no setuid helper, no sudo.
//!
//! Starting the unit waits for the attach (`Type=oneshot`), on the
//! attacher's thread, as `usbip attach` does on Windows; stopping it
//! detaches. No ports to remember: the bus ID names the instance.

// =============================================================================
// Imports
// =============================================================================

use std::process::Command;

// =============================================================================
// Constants
// =============================================================================

/// The template unit the packages install
/// (`packaging/linux/blueteeth-usbip@.service`).
pub const UNIT_PREFIX: &str = "blueteeth-usbip@";

/// Every instance, for stopping attaches left by an earlier run.
pub const ALL_UNITS: &str = "blueteeth-usbip@*.service";

// =============================================================================
// Public API
// =============================================================================

/// The unit for `busid` on the USB/IP server at `127.0.0.1:port`, or
/// `None` if `busid` isn't a bus ID the server gives (`<bus>-<port>`, ports
/// dotted, digits only) or `port` is 0, so nothing else can reach
/// systemd's command line.
#[must_use]
pub fn unit_for(port: u16, busid: &str) -> Option<String> {
    let (bus, ports) = busid.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit());
    let ok =
        port != 0 && digits(bus) && ports.split('.').count() <= 7 && ports.split('.').all(digits);
    ok.then(|| format!("{UNIT_PREFIX}{port}-{busid}.service"))
}

/// Attaches `busid` from the USB/IP server on `port`: starts its unit and
/// waits for the attach.
///
/// # Errors
/// What went wrong, for the log: a bad bus ID, `systemctl` missing, or the
/// start refused or failed (its own message).
pub fn attach(port: u16, busid: &str) -> Result<(), String> {
    let unit = unit_for(port, busid).ok_or_else(|| format!("{busid:?} isn't a bus ID"))?;
    systemctl("start", &unit)
}

/// Detaches `busid`: stops its unit (nothing if it isn't running).
///
/// # Errors
/// As [`attach`].
pub fn detach(port: u16, busid: &str) -> Result<(), String> {
    let unit = unit_for(port, busid).ok_or_else(|| format!("{busid:?} isn't a bus ID"))?;
    systemctl("stop", &unit)
}

/// Stops every attach left from an earlier run, whose bus IDs may now
/// belong to other devices.
///
/// # Errors
/// As [`attach`].
pub fn stop_all() -> Result<(), String> {
    systemctl("stop", ALL_UNITS)
}

/// The `systemctl` arguments for `verb` on `unit`: the system manager,
/// never a password prompt (the polkit rule allows it or it fails).
#[must_use]
pub fn systemctl_args<'a>(verb: &'a str, unit: &'a str) -> [&'a str; 3] {
    [verb, "--no-ask-password", unit]
}

// =============================================================================
// Helpers
// =============================================================================

fn systemctl(verb: &str, unit: &str) -> Result<(), String> {
    let output = Command::new("systemctl")
        .args(systemctl_args(verb, unit))
        .output()
        .map_err(|e| format!("can't run systemctl: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "systemctl {verb} {unit} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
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
    fn bus_ids_name_their_unit_and_nothing_else_gets_through() {
        assert_eq!(
            unit_for(3240, "1-1").as_deref(),
            Some("blueteeth-usbip@3240-1-1.service")
        );
        assert_eq!(
            unit_for(13240, "1-12.3").as_deref(),
            Some("blueteeth-usbip@13240-1-12.3.service")
        );
        assert_eq!(unit_for(0, "1-1"), None);
        for bad in [
            "",
            "1",
            "1-",
            "-1",
            "a-1",
            "1-1;reboot",
            "1-1 --now",
            "1-1/../x",
            "1-1.",
            "1234-1",
            "1-1.2.3.4.5.6.7.8",
            "1-*",
        ] {
            assert_eq!(unit_for(3240, bad), None, "{bad:?}");
        }
    }

    #[test]
    fn systemctl_never_prompts() {
        assert_eq!(
            systemctl_args("start", "blueteeth-usbip@3240-1-1.service"),
            [
                "start",
                "--no-ask-password",
                "blueteeth-usbip@3240-1-1.service"
            ]
        );
    }
}
