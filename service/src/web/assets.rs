//! The window's files, built into the service (no files to install, nothing
//! read from disk at run time). They hold no data, so they need no token.

// =============================================================================
// Types
// =============================================================================

/// One file the window loads.
#[derive(Debug, PartialEq, Eq)]
pub struct Asset {
    /// Its path in the URL, such as `/pages/home.js`.
    pub path: &'static str,
    /// Its `Content-Type`.
    pub content_type: &'static str,
    /// Its text.
    pub body: &'static str,
}

// =============================================================================
// Public API
// =============================================================================

/// What names this build's files, as an `ETag`: the browser keeps them and
/// asks whether they still are these, instead of fetching 40 files on every
/// load. One for all, from all their text: a page from two builds would not
/// fit together.
#[must_use]
pub fn tag() -> &'static str {
    use sha2::{Digest, Sha256};
    static TAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TAG.get_or_init(|| {
        let mut hash = Sha256::new();
        for asset in ASSETS {
            hash.update(asset.path.as_bytes());
            hash.update([0]);
            hash.update(asset.body.as_bytes());
            hash.update([0]);
        }
        let hex: String = hash.finalize()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("\"{hex}\"")
    })
}

// =============================================================================
// Constants
// =============================================================================

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const SVG: &str = "image/svg+xml";

macro_rules! asset {
    ($path:literal, $kind:expr) => {
        Asset {
            path: concat!("/", $path),
            content_type: $kind,
            body: include_str!(concat!("../../web/", $path)),
        }
    };
}

/// Every file, `service/web/**`.
pub const ASSETS: &[Asset] = &[
    asset!("index.html", HTML),
    asset!("icon.svg", SVG),
    asset!("play.html", HTML),
    asset!("play.css", CSS),
    asset!("play.js", JS),
    asset!("reach.js", JS),
    asset!("app.css", CSS),
    asset!("app.js", JS),
    asset!("api.js", JS),
    asset!("ask.js", JS),
    asset!("paused.js", JS),
    asset!("popup.js", JS),
    asset!("dom.js", JS),
    asset!("demo.js", JS),
    asset!("rooms.js", JS),
    asset!("node-page.js", JS),
    asset!("node-wifi.js", JS),
    asset!("pads.js", JS),
    asset!("places.js", JS),
    asset!("icons.js", JS),
    asset!("looks.js", JS),
    asset!("node-logs.js", JS),
    asset!("touchpad.js", JS),
    asset!("scope.js", JS),
    asset!("tools.js", JS),
    asset!("wifi.js", JS),
    asset!("links.js", JS),
    asset!("ends.js", JS),
    asset!("listing.js", JS),
    asset!("graph.js", JS),
    asset!("paths.js", JS),
    asset!("plan.js", JS),
    asset!("rebalance.js", JS),
    asset!("pages/automations.js", JS),
    asset!("pages/buttons.js", JS),
    asset!("pages/capture.js", JS),
    asset!("pages/conpair.js", JS),
    asset!("pages/consoles.js", JS),
    asset!("pages/tvs.js", JS),
    asset!("pages/coverage.js", JS),
    asset!("testviews.js", JS),
    asset!("pages/devices.js", JS),
    asset!("pages/devtable.js", JS),
    asset!("pages/checkup.js", JS),
    asset!("pages/diagnose.js", JS),
    asset!("pages/firmware.js", JS),
    asset!("pages/guide.js", JS),
    asset!("pages/home.js", JS),
    asset!("pages/log.js", JS),
    asset!("pages/mqtt.js", JS),
    asset!("pages/network.js", JS),
    asset!("pages/phones.js", JS),
    asset!("pages/nodes.js", JS),
    asset!("pages/pair.js", JS),
    asset!("pages/players.js", JS),
    asset!("pages/playphone.js", JS),
    asset!("pages/quick.js", JS),
    asset!("pages/access.js", JS),
    asset!("pages/controls.js", JS),
    asset!("pages/defaults.js", JS),
    asset!("pages/choosing.js", JS),
    asset!("pages/map.js", JS),
    asset!("pages/radio.js", JS),
    asset!("pages/settings.js", JS),
    asset!("pages/signal.js", JS),
    asset!("pages/test.js", JS),
    asset!("pages/wifi.js", JS),
    asset!("pages/upgrade.js", JS),
];

// =============================================================================
// Public API
// =============================================================================

/// The file at `path`; `/` is `index.html`.
#[must_use]
pub fn find(path: &str) -> Option<&'static Asset> {
    let path = if path == "/" { "/index.html" } else { path };
    ASSETS.iter().find(|a| a.path == path)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_found_with_their_types() {
        assert_eq!(find("/").map(|a| a.path), Some("/index.html"));
        assert_eq!(find("/pages/home.js").map(|a| a.content_type), Some(JS));
        assert_eq!(find("/app.css").map(|a| a.content_type), Some(CSS));
        assert!(find("/../Cargo.toml").is_none());
        assert!(find("/pages/").is_none());
    }

    #[test]
    fn every_web_file_is_built_in() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
        let mut on_disk = Vec::new();
        for sub in ["", "pages"] {
            for entry in std::fs::read_dir(dir.join(sub))
                .into_iter()
                .flatten()
                .flatten()
            {
                if entry.path().is_file() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    on_disk.push(if sub.is_empty() {
                        format!("/{name}")
                    } else {
                        format!("/{sub}/{name}")
                    });
                }
            }
        }
        for path in &on_disk {
            assert!(find(path).is_some(), "{path} isn't built in");
        }
        assert_eq!(on_disk.len(), ASSETS.len());
    }

    /// The window says what a node's firmware is too old for before anything
    /// is asked of it, so it keeps the same versions as the service.
    #[test]
    fn the_window_and_the_service_agree_on_firmware_versions() {
        use crate::web::{
            model, node_wifi, pairing, signal, WIFI_SCAN_FIRMWARE, WIFI_SCAN_OVER_WIFI,
            WIFI_SETUP_FIRMWARE,
        };
        use blueteeth_core::ota;
        for (path, text, version) in [
            (
                "/node-page.js",
                "GO_BACK_FIRMWARE = ",
                ota::GO_BACK_FIRMWARE,
            ),
            ("/node-page.js", "GO_BACK_FLOOR = ", ota::GO_BACK_FLOOR),
            (
                "/node-page.js",
                "QUIET_FIRMWARE = ",
                pairing::QUIET_LIGHT_FIRMWARE,
            ),
            ("/pages/nodes.js", "OTA_FIRMWARE = ", ota::OTA_FIRMWARE),
            (
                "/pages/nodes.js",
                "BLUETOOTH_FIRMWARE = ",
                model::BLUETOOTH_FIRMWARE,
            ),
            (
                "/node-wifi.js",
                "CHANGE_FIRMWARE = ",
                node_wifi::WIFI_CHANGE_FIRMWARE,
            ),
            ("/node-wifi.js", "SETUP_FIRMWARE = ", WIFI_SETUP_FIRMWARE),
            ("/node-wifi.js", "{ usb: ", WIFI_SCAN_FIRMWARE),
            ("/node-wifi.js", ", wifi: ", WIFI_SCAN_OVER_WIFI),
            (
                "/pages/signal.js",
                "SIGNAL_FIRMWARE = ",
                signal::SIGNAL_FIRMWARE,
            ),
        ] {
            let [major, minor, patch] = version;
            let wanted = format!("{text}'{major}.{minor}.{patch}'");
            assert!(
                find(path).is_some_and(|a| a.body.contains(&wanted)),
                "{path} has no {wanted}"
            );
        }
    }
}
