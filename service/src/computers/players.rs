//! Servers that play no devices (docs/clustering.md, "A server that plays no
//! devices"; owner, 2026-12-24): a headless server holds nodes and settings
//! like any other, but no device is ever presented to it.
//!
//! - Which servers those are is an item per server in the shared table
//!   ([`PREFIX`]), so every server knows it, also of one that is offline.
//! - [`Computers::target`] never chooses such a server: a device set to play
//!   there plays where the default says, or on another that does play, and
//!   one whose computer is away waits rather than fall back to it.
//! - Quick switches skip it, and the window, Home Assistant and "Steal
//!   device" don't offer it.
//! - Outside a cluster it means nothing: the devices have nowhere else to go.
//! - Servers before this one keep the item without using it, so one of them
//!   that holds a node can still send a device there.

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeSet;

use log::info;
use serde_json::{json, Value};

use super::{Computers, THIS};

// =============================================================================
// Constants
// =============================================================================

/// Where the choice is in the shared table: `plays_nothing/<server id>`,
/// `true`; no item: it plays devices.
const PREFIX: &str = "plays_nothing/";

// =============================================================================
// Public API
// =============================================================================

impl Computers {
    /// The members of the cluster that play no devices, by id; none outside
    /// a cluster.
    #[must_use]
    pub fn idle_servers(&self) -> BTreeSet<String> {
        let own = self.own_id();
        let idle: BTreeSet<String> = self
            .sharing
            .under(PREFIX)
            .into_iter()
            .filter(|(id, on)| *on == Value::Bool(true) && self.current_member(id).is_some())
            .map(|(id, _)| id)
            .collect();
        // Alone (it left, or the others were removed): it plays its devices.
        let others = !idle.is_empty() && self.members().values().any(|m| !m.removed && m.id != own);
        if others {
            idle
        } else {
            BTreeSet::new()
        }
    }

    /// Whether `computer`, a server's id or `this`, may play devices.
    #[must_use]
    pub fn plays_devices(&self, computer: &str) -> bool {
        let id = if computer == THIS {
            self.own_id()
        } else {
            computer.to_owned()
        };
        !self.idle_servers().contains(&id)
    }

    /// Whether another server of the cluster plays devices, so that this one
    /// needn't.
    #[must_use]
    pub fn others_play(&self) -> bool {
        self.other_player(&self.own_id()).is_some()
    }

    /// Has server `id` (this one, or another member) play devices or not.
    /// Answers where devices without a choice of their own can go instead of
    /// it: this server if it plays, else the first that does, by name, one
    /// that is connected before one that isn't. As settings name it: `this`
    /// or an id.
    ///
    /// # Errors
    /// If it isn't in the cluster, or is the last that plays devices.
    pub fn set_plays_devices(&self, id: &str, on: bool) -> Result<String, String> {
        let Some(member) = self.current_member(id) else {
            return Err("That server isn't in the cluster".to_owned());
        };
        let instead = self.other_player(id);
        let key = format!("{PREFIX}{id}");
        if on {
            self.publish(&key, None);
        } else if instead.is_none() {
            return Err("No other server plays devices, so this one has to".to_owned());
        } else {
            self.publish(&key, Some(json!(true)));
        }
        let name = self.display_name(id).unwrap_or(member.name);
        info!(
            "cluster: {name} plays {}",
            if on { "devices" } else { "no devices" }
        );
        self.follow_players();
        Ok(instead.unwrap_or_else(|| THIS.to_owned()))
    }

    /// A server other than `except` that plays devices ([`THIS`] for this
    /// one).
    pub(super) fn other_player(&self, except: &str) -> Option<String> {
        let idle = self.idle_servers();
        let own = self.own_id();
        if own != except && !idle.contains(&own) {
            return Some(THIS.to_owned());
        }
        let inner = self.inner();
        inner
            .joined
            .iter()
            .filter(|(id, _)| *id != except && !idle.contains(*id))
            .min_by_key(|(id, peer)| {
                let down = peer.state != super::LinkState::Connected;
                (down, peer.name.to_lowercase(), (*id).clone())
            })
            .map(|(id, _)| id.clone())
    }

    /// Places devices again once which servers play changed, here or on
    /// another server.
    pub(super) fn follow_players(&self) {
        let now = self.idle_servers();
        let before = std::mem::replace(&mut *super::lock(&self.idle_seen), now.clone());
        if before != now {
            self.bump();
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::computers::names::tests::{cluster_of_two, ME, OTHER};
    use crate::computers::{LinkState, Target};
    use crate::web::settings::Config;
    use std::time::{Duration, Instant};

    const PAD: [u8; 6] = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];

    fn playing(computer: &str, when_away: &str) -> Config {
        let mut config = Config::default();
        config.settings.computers.default = computer.into();
        config.settings.computers.when_away = when_away.into();
        config
    }

    #[test]
    fn a_device_never_plays_on_a_server_that_plays_none() {
        let hub = cluster_of_two();
        hub.set_state(OTHER, LinkState::Connected);
        let now = Instant::now();
        let target = |config: &Config, at| hub.target(config, &PAD, at);

        assert!(hub.others_play());
        let instead = hub.set_plays_devices(OTHER, false).unwrap();
        assert!(!hub.others_play());
        assert_eq!(instead, THIS);
        assert!(!hub.plays_devices(OTHER) && hub.plays_devices(THIS));
        assert_eq!(target(&playing(OTHER, "fallback"), now), Target::Here);
        // One has to.
        assert!(hub.set_plays_devices(ME, false).is_err());
        assert!(hub.set_plays_devices("RC00000000000099", false).is_err());

        hub.set_plays_devices(OTHER, true).unwrap();
        assert_eq!(hub.set_plays_devices(ME, false).unwrap(), OTHER);
        let on_desk = Target::On(OTHER.into());
        assert_eq!(target(&playing(THIS, "fallback"), now), on_desk);
        assert_eq!(
            target(&playing("RC00000000000099", "fallback"), now),
            on_desk
        );
        // Its computer off: it waits, it doesn't fall back to here.
        hub.set_grace(Duration::from_secs(1));
        hub.set_state(OTHER, LinkState::Connecting);
        let later = Instant::now() + Duration::from_secs(9);
        let waits = Target::Waiting(OTHER.into());
        assert_eq!(target(&playing(OTHER, "fallback"), later), waits);
    }

    #[test]
    fn placing_starts_again_when_it_changes() {
        let hub = cluster_of_two();
        let before = hub.epoch();
        hub.set_plays_devices(OTHER, false).unwrap();
        let changed = hub.epoch();
        assert_ne!(changed, before);
        hub.follow_players();
        assert_eq!(hub.epoch(), changed, "once");
    }
}
