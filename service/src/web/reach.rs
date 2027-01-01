//! Who on the network may connect: the settings, the cluster's servers and
//! the gate put together ([`crate::subnets`]; docs/network-access.md).

// =============================================================================
// Imports
// =============================================================================

use std::net::IpAddr;
use std::time::Instant;

use serde_json::{json, Value};

use super::pairing::{refused, Refused};
use super::settings::Network;
use super::Shared;
use crate::computer_id::is_computer_id;
use crate::subnets::{Door, Rules, Subnet, Why};
use crate::tunnel::net::Caller;

// =============================================================================
// Public API
// =============================================================================

/// What the window says to a device that would shut itself out.
const SHUTS_OUT: &str =
    "That would shut out the device you're using now. Change it on the PC itself.";

impl Shared {
    /// Whether a connection from `ip` is let in.
    #[must_use]
    pub fn admits(&self, ip: IpAddr, door: Door) -> bool {
        ip.is_loopback() || self.gate.admits(ip, door, &self.reach_rules())
    }

    /// Whether the node listener takes a connection from `ip`. A server of
    /// the cluster is let in wherever it calls from, unless it's blocked: it
    /// may have a new address. Until it says who it is, one that could be a
    /// server is heard.
    #[must_use]
    pub fn admits_link(&self, ip: IpAddr, caller: Caller<'_>) -> bool {
        let heard = match caller {
            Caller::Unknown => true,
            Caller::Joining => false,
            Caller::Node(serial) => is_computer_id(serial) && self.computers().is_used_by(serial),
        };
        (heard && self.gate.may_be_server(ip, &self.reach_rules())) || self.admits(ip, Door::Link)
    }

    /// For the window: this computer's subnets and whom it refused.
    pub(super) fn reach_json(&self) -> Value {
        let now = Instant::now();
        let refused = self.gate.refused(&self.reach_rules());
        let refused = refused.iter().map(|r| {
            json!({
                "ip": r.ip.to_string(),
                "subnet": Subnet::around(r.ip),
                "window": r.door == Door::Window,
                "blocked": r.why == Why::Blocked,
                "times": r.times,
                "ago_s": now.saturating_duration_since(r.at).as_secs(),
            })
        });
        json!({ "local": self.gate.local(), "refused": refused.collect::<Vec<_>>() })
    }

    /// Checks that a change of settings asked for by the device at `ip`
    /// doesn't shut that device out. `fields` is the change's `network` part.
    ///
    /// # Errors
    /// That it would.
    pub(super) fn keeps_in(&self, ip: IpAddr, fields: &Value) -> Result<(), Refused> {
        let mut network = self.config().settings.network.clone();
        if let Some(only) = fields["only_local"].as_bool() {
            network.only_local = only;
        }
        let list = |field: &str| serde_json::from_value::<Vec<Subnet>>(fields[field].clone()).ok();
        if let Some(allow) = list("allow_subnets") {
            network.allow_subnets = allow;
        }
        if let Some(block) = list("block_subnets") {
            network.block_subnets = block;
        }
        let IpAddr::V4(ip) = ip.to_canonical() else {
            return Ok(());
        };
        let rules = self.rules_of(network);
        self.gate
            .admitted(ip, &rules)
            .map_err(|_| refused(409, SHUTS_OUT))
    }

    fn reach_rules(&self) -> Rules {
        let network = self.config().settings.network.clone();
        self.rules_of(network)
    }

    fn rules_of(&self, network: Network) -> Rules {
        Rules {
            only_local: network.only_local,
            allow: network.allow_subnets,
            block: network.block_subnets,
            servers: self.computers().server_ips(),
        }
    }
}
