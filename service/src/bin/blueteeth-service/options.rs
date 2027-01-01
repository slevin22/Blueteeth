//! What the service was started with, and its settings file.

use std::path::PathBuf;
use std::sync::Arc;

use blueteeth::profile::Choices;
use blueteeth::tunnel::keys::KeyStore;
use blueteeth::web::settings::Config;
use blueteeth::web::Shared;
use log::{info, warn};

use crate::attach::Attach;
use crate::grace::Grace;
use crate::presenting::Joycons;

/// Command-line options.
#[derive(Clone)]
pub(crate) struct Options {
    pub(crate) attach: Attach,
    pub(crate) stats: bool,
    /// Read every input and feature report a device declares when it
    /// connects, and log them: for learning a new controller.
    pub(crate) read_reports: bool,
    /// How the owner wants devices presented (from the command line; the
    /// settings add to it at each connect).
    pub(crate) choices: Choices,
    /// What the window shows, and the settings.
    pub(crate) shared: Arc<Shared>,
    /// The nodes' keys for Wi-Fi, or `None` if there's no place for them.
    pub(crate) keys: Option<Arc<KeyStore>>,
    /// Devices away for their grace period, on any node.
    pub(crate) grace: Grace,
    /// Joy-Cons in pair mode on every node, and their pair devices: a
    /// pair's halves may be connected through different nodes.
    pub(crate) joycons: Joycons,
}

/// A `VID:PID` pair in hex, such as `2dc8:6006`.
fn parse_ids(text: &str) -> Option<(u16, u16)> {
    let (vendor, product) = text.split_once(':')?;
    Some((
        u16::from_str_radix(vendor, 16).ok()?,
        u16::from_str_radix(product, 16).ok()?,
    ))
}

pub(crate) fn parse_options(shared: Arc<Shared>) -> Result<Options, String> {
    const USAGE: &str = "usage: blueteeth-service [--no-attach] [--stats] [--read-reports] \
        [--passthrough VID:PID]...\n       blueteeth-service --install-service [--leave-stopped] | --uninstall-service \
        | --give-back-adapters (Windows, elevated)";
    let mut attach = true;
    let mut stats = false;
    let mut read_reports = false;
    let mut choices = Choices::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--no-attach" => attach = false,
            // Running as the Windows service (handled in main).
            "--service" => {}
            "--stats" => stats = true,
            "--read-reports" => read_reports = true,
            "--passthrough" => {
                let ids = args.next().as_deref().and_then(parse_ids);
                choices.passthrough.push(ids.ok_or(USAGE)?);
            }
            _ => return Err(USAGE.to_owned()),
        }
    }
    let usbip = attach.then(blueteeth::attach_driver::windows_tool);
    // Linux: root attaches, through the packages' helper unit.
    let helper = cfg!(target_os = "linux");
    let keys = KeyStore::default_dir().map(|dir| Arc::new(KeyStore::new(dir)));
    Ok(Options {
        attach: Attach {
            usbip,
            helper,
            ports: Arc::default(),
            plugs: Arc::default(),
            mouse: Arc::default(),
        },
        stats,
        read_reports,
        choices,
        shared,
        keys,
        grace: Grace::default(),
        joycons: Joycons::default(),
    })
}

/// The settings, or the defaults if the file is missing or bad, and where
/// they are saved. A bad file is kept beside its place (`config.toml.bad`) for
/// the owner to mend, as the next save would replace it; if it can't be moved,
/// nothing is saved. The sharing then fills the defaults in from its table
/// (`blueteeth::computers::sharing`).
pub(crate) fn load_settings(path: Option<PathBuf>) -> (Config, Option<PathBuf>) {
    let Some(path) = path else {
        warn!("no place for the settings file; settings last until the service stops");
        return (Config::default(), None);
    };
    let e = match Config::load_noting(&path) {
        Ok((config, note)) => {
            info!("settings from {}", path.display());
            if !note.refused.is_empty() {
                warn!(
                    "{}: this version can't use {}; left out",
                    path.display(),
                    note.refused.join(", ")
                );
                if note.closed_window() {
                    warn!(
                        "who may use the window from the network isn't known then, so it's off: \
                         check Settings \u{2192} Access and Network \u{2192} Who may connect, and turn it on again"
                    );
                }
            }
            return (config, Some(path));
        }
        Err(e) => e,
    };
    match blueteeth::private_files::keep_aside(&path) {
        Ok(aside) => {
            warn!(
                "{}: {e}; kept as {}, and not used",
                path.display(),
                aside.unwrap_or_default().display()
            );
            (Config::default(), Some(path))
        }
        Err(why) => {
            warn!(
                "{}: {e}, and it can't be moved aside ({why}); settings last until the service \
                 stops",
                path.display()
            );
            (Config::default(), None)
        }
    }
}
