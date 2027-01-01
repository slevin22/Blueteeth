//! One computer: devices come, go, pair up and are built again.

use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc;

use blueteeth::server::Server;
use blueteeth::tunnel::message::Message;
use serde_json::json;

use super::{
    busid, connect, ds4, family, joycons, options, pad, partner, patch_device, take_quiet,
    TestNode, NODE,
};
use crate::grace::{lock_grace, resume};
use crate::players::{show_players, ShownPlayers};
use crate::presenting::Presenting;
use crate::routing::choices_for;

#[test]
fn player_slots_reach_the_lights_once_per_change() {
    let (server, options) = (Server::new(), options());
    let (outputs, sent) = mpsc::channel();
    let mut presenting = Presenting::default();
    let mut shown = ShownPlayers::default();
    // Output goes through each device's relay thread: let it arrive.
    let lights = |sent: &mpsc::Receiver<Message>| -> Vec<(u8, Vec<u8>)> {
        take_quiet(sent)
            .into_iter()
            .filter_map(|m| match m {
                Message::OutputReport { dev, report, .. } => Some((dev, report)),
                _ => None,
            })
            .collect()
    };
    connect(&mut presenting, &server, &options, &ds4(), &outputs);
    let [left, right] = joycons();
    connect(&mut presenting, &server, &options, &left, &outputs);
    connect(&mut presenting, &server, &options, &right, &outputs);
    lights(&sent);
    show_players(NODE, &mut presenting, &mut shown, &options.shared);
    // The DS4 is player 1 (its light bar goes blue), the pair 2.
    let ds4_out: Vec<Vec<u8>> = lights(&sent)
        .into_iter()
        .filter(|(dev, _)| *dev == 0)
        .map(|(_, r)| r)
        .collect();
    assert_eq!(ds4_out.len(), 1);
    assert_eq!(&ds4_out[0][8..11], &[0x00, 0x00, 0xC0], "player 1: blue");
    assert_eq!(
        shown.lights,
        HashMap::from([
            (0, (1, [0, 0, 0xC0])),
            (1, (2, [0xC0, 0, 0])),
            (2, (2, [0xC0, 0, 0]))
        ])
    );
    // Nothing changed: nothing sent.
    show_players(NODE, &mut presenting, &mut shown, &options.shared);
    assert!(lights(&sent).is_empty());
    // Pinned to 3: shown again, once.
    let address = blueteeth::web::model::address_text(&ds4().address);
    let mut config = options.shared.config();
    config
        .patch_device(&address, &json!({"player": "3"}))
        .unwrap();
    options.shared.player_rules_changed(&config);
    drop(config);
    show_players(NODE, &mut presenting, &mut shown, &options.shared);
    let out = lights(&sent);
    assert_eq!(out.len(), 1);
    assert_eq!(&out[0].1[8..11], &[0x00, 0xC0, 0x00], "player 3: green");
    // Another colour for player 3: only that one is told.
    let mut config = options.shared.config();
    let mine = json!({"controllers": {"player_colours": {"3": "#0A141E"}}});
    config.patch_settings(&mine).unwrap();
    let epoch = options.shared.players_epoch();
    options.shared.player_rules_changed(&config);
    assert_ne!(options.shared.players_epoch(), epoch);
    assert_eq!(config.grip_colours()[1..3], ["#e63946", "#0a141e"]);
    for bad in [json!({"9": "#000000"}), json!({"1": "blue"})] {
        let bad = json!({"controllers": {"player_colours": bad}});
        assert!(config.patch_settings(&bad).is_err());
    }
    drop(config);
    show_players(NODE, &mut presenting, &mut shown, &options.shared);
    let out = lights(&sent);
    assert_eq!(out.len(), 1);
    assert_eq!(&out[0].1[8..11], &[10, 20, 30]);
    let mut config = options.shared.config();
    let none = json!({"controllers": {"player_colours": {"3": null}}});
    config.patch_settings(&none).unwrap();
    assert_eq!(config.player_colour(&address, 3), [0x00, 0xC0, 0x00]);
    // The controller's own colour, where the player has none.
    config
        .patch_device(&address, &json!({"color": "#010203"}))
        .unwrap();
    assert_eq!(config.player_colour(&address, 3), [1, 2, 3]);
    assert_eq!(config.grip_colours()[2], "#010203");
    // Given a number on one PC only, as with several.
    let one = json!({"player": "auto", "player_on": {"RC00000000000001": "4"}});
    config.patch_device(&address, &one).unwrap();
    assert_eq!(config.grip_colours()[2..], ["#f6c945", "#010203"]);
    config.patch_settings(&mine).unwrap();
    assert_eq!(config.player_colour(&address, 3), [10, 20, 30]);
    assert_eq!(config.grip_colours()[2], "#0a141e");
}

#[test]
fn reconnect_plugs_in_a_fresh_device_with_bluetooth_left_alone() {
    let (server, options) = (Server::new(), options());
    let (outputs, sent) = mpsc::channel();
    let mut presenting = Presenting::default();
    let dev = ds4();
    connect(&mut presenting, &server, &options, &dev, &outputs);
    let before = busid(&presenting, 0);
    while sent.try_recv().is_ok() {}

    assert_eq!(presenting.dev_of(&dev.address), Some(0));
    let read = presenting.rebuild(&server, &options, NODE, &[0], &outputs);
    assert_eq!(read, vec![0], "a DS4's reports are read again");
    assert_ne!(busid(&presenting, 0), before, "a new virtual device");
    assert_eq!(family(&presenting, 0), "DualShock 4");
    // Only the fresh device's own output (its light) goes to the node:
    // nothing that touches the Bluetooth link.
    assert!(sent
        .try_iter()
        .all(|m| matches!(m, Message::OutputReport { .. } | Message::GetReport { .. })));
    let model = options.shared.model();
    assert_eq!(model.devices.len(), 1);
    assert!(model.devices[0].connected);
    assert_eq!(
        model.devices[0].busid.as_deref(),
        Some(busid(&presenting, 0).as_str())
    );
}

#[test]
fn a_presentation_change_rebuilds_only_the_devices_it_changes() {
    let (server, options) = (Server::new(), options());
    let (outputs, _sent) = mpsc::channel();
    let mut presenting = Presenting::default();
    let dev = ds4();
    let wii = pad(5, 0x0330, "Nintendo RVL-CNT-01-UC");
    connect(&mut presenting, &server, &options, &dev, &outputs);
    connect(&mut presenting, &server, &options, &wii, &outputs);
    assert!(presenting.changed(&options).is_empty());

    // The default to Xbox 360: the DS4 changes, the Wii U pad already is one.
    options
        .shared
        .config()
        .patch_settings(&json!({"controllers": {"presentation": "xbox360"}}))
        .unwrap();
    assert_eq!(presenting.changed(&options), vec![0]);
    let wii_busid = busid(&presenting, 5);
    presenting.rebuild(&server, &options, NODE, &[0], &outputs);
    assert_eq!(
        family(&presenting, 0),
        "Xbox 360 controller, from DualShock 4"
    );
    assert_eq!(busid(&presenting, 5), wii_busid);
    assert!(presenting.changed(&options).is_empty(), "applied");

    // Its own setting back to native, then passthrough.
    patch_device(&options, &dev, &json!({"presentation": "native"}));
    assert_eq!(presenting.changed(&options), vec![0]);
    presenting.rebuild(&server, &options, NODE, &[0], &outputs);
    assert_eq!(family(&presenting, 0), "DualShock 4");
    patch_device(&options, &dev, &json!({"presentation": "passthrough"}));
    presenting.rebuild(
        &server,
        &options,
        NODE,
        &presenting.changed(&options),
        &outputs,
    );
    assert_eq!(family(&presenting, 0), "HID passthrough");
}

#[test]
fn joycons_split_and_join_when_their_mode_changes() {
    let (server, options) = (Server::new(), options());
    let (outputs, _sent) = mpsc::channel();
    let mut presenting = Presenting::default();
    let [left, right] = joycons();
    connect(&mut presenting, &server, &options, &left, &outputs);
    connect(&mut presenting, &server, &options, &right, &outputs);
    let paired = busid(&presenting, 1);
    assert_eq!(busid(&presenting, 2), paired, "one pair device");
    assert_eq!(partner(&options, &left), Some(right.address));

    // Reconnecting either half rebuilds the pair device.
    presenting.rebuild(&server, &options, NODE, &[2], &outputs);
    let rebuilt = busid(&presenting, 1);
    assert_ne!(rebuilt, paired);
    assert_eq!(busid(&presenting, 2), rebuilt);
    assert_eq!(partner(&options, &right), Some(left.address));

    // Pair → single (the default): the pair goes, each half gets its own.
    options
        .shared
        .config()
        .patch_settings(&json!({"controllers": {"joycon": "single"}}))
        .unwrap();
    let changed = presenting.changed(&options);
    assert_eq!(changed, vec![1, 2]);
    presenting.rebuild(&server, &options, NODE, &changed, &outputs);
    assert_ne!(busid(&presenting, 1), busid(&presenting, 2));
    assert_ne!(busid(&presenting, 1), rebuilt);
    assert_ne!(busid(&presenting, 2), rebuilt);

    // Single → pair for one half only: it becomes a pair device of its
    // own, waiting for its partner; the other stays single.
    let single_right = busid(&presenting, 2);
    patch_device(&options, &left, &json!({"joycon": "pair"}));
    let changed = presenting.changed(&options);
    assert_eq!(changed, vec![1]);
    let single_left = busid(&presenting, 1);
    presenting.rebuild(&server, &options, NODE, &changed, &outputs);
    assert_ne!(busid(&presenting, 1), single_left);
    assert_eq!(busid(&presenting, 2), single_right);
    assert_ne!(busid(&presenting, 1), single_right, "not into the single");

    // And the other: it joins the first.
    patch_device(&options, &right, &json!({"joycon": "pair"}));
    let changed = presenting.changed(&options);
    assert_eq!(changed, vec![2]);
    presenting.rebuild(&server, &options, NODE, &changed, &outputs);
    assert_eq!(busid(&presenting, 1), busid(&presenting, 2));
    assert_eq!(partner(&options, &left), Some(right.address));
}

#[test]
fn a_pair_spans_two_nodes_and_a_half_moving_node_rejoins_it() {
    let (server, options) = (Server::new(), options());
    let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
    let [left, right] = joycons();
    a.connect(&server, &options, &left);
    a.connect(&server, &options, &right);
    let paired = a.busid(1);
    assert_eq!(a.busid(2), paired);

    // The right half drops, and comes back through the other node.
    a.presenting.disconnected(&server, &options, "A", 2, 0x08);
    assert_eq!(a.busid(1), paired, "the left keeps the pair device");
    let _ = a.take_sent();
    let mut moved = right.clone();
    moved.dev = 0;
    b.connect(&server, &options, &moved);
    assert_eq!(b.busid(0), paired, "rejoined through node B");
    assert_eq!(partner(&options, &left), Some(right.address));
    assert_eq!(b.output_devs(), BTreeSet::from([0]), "its init through B");
    let through_a = a.output_devs();
    assert!(
        through_a.is_empty(),
        "nothing for it through A: {through_a:?}"
    );
    {
        let model = options.shared.model();
        let shown = model
            .devices
            .iter()
            .find(|d| d.name == "Joy-Con (L)")
            .unwrap();
        assert_eq!(
            model.pair_with(shown).map(|d| d.node.as_deref()),
            Some(Some("B"))
        );
    }

    // Both halves' reports reach the one device, from either node.
    let report = |b: u8| {
        let mut full = vec![0u8; 49];
        full[0] = 0x30;
        full[5] = b;
        full
    };
    a.presenting
        .devices
        .get_mut(&1)
        .unwrap()
        .1
        .input(report(1), Default::default());
    b.presenting
        .devices
        .get_mut(&0)
        .unwrap()
        .1
        .input(report(0), Default::default());
    let [l, r] = [&a.presenting.devices[&1].1, &b.presenting.devices[&0].1];
    assert!(l.pair().unwrap().same(&r.pair().unwrap()));

    // The left half leaves: the right keeps the device.
    a.presenting.disconnected(&server, &options, "A", 1, 0x13);
    assert_eq!(b.busid(0), paired);
    assert!(lock_grace(&options.grace).is_empty(), "never held");
    assert_eq!(partner(&options, &right), None);
}

#[test]
fn a_half_back_through_another_node_before_the_first_noticed_takes_its_place() {
    let (server, options) = (Server::new(), options());
    let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
    let [left, right] = joycons();
    a.connect(&server, &options, &left);
    a.connect(&server, &options, &right);
    let paired = a.busid(1);
    let mut moved = right.clone();
    moved.dev = 0;
    b.connect(&server, &options, &moved);
    assert_eq!(b.busid(0), paired);
    // Node A notices only now: the pair and its new place stay.
    a.presenting.disconnected(&server, &options, "A", 2, 0x08);
    assert_eq!(a.busid(1), paired);
    assert_eq!(b.busid(0), paired);
    assert_eq!(partner(&options, &left), Some(right.address));
    let converter = &b.presenting.devices[&0].1;
    assert_eq!(converter.family(), "Switch Pro Controller, from Joy-Con");
}

#[test]
fn automatic_pairs_with_the_most_recently_connected_waiting_half() {
    let (server, options) = (Server::new(), options());
    let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
    let older = pad(1, 0x2006, "Joy-Con (L)");
    let newer = pad(3, 0x2006, "Joy-Con (L)");
    let right = pad(2, 0x2007, "Joy-Con (R)");
    a.connect(&server, &options, &older);
    b.connect(&server, &options, &newer);
    assert_ne!(a.busid(1), b.busid(3), "two waiting halves");
    a.connect(&server, &options, &right);
    assert_eq!(a.busid(2), b.busid(3), "joined the newer, on node B");
    assert_ne!(a.busid(2), a.busid(1));
    assert_eq!(partner(&options, &right), Some(newer.address));
}

#[test]
fn a_chosen_partner_beats_automatic_and_works_both_ways() {
    let (server, options) = (Server::new(), options());
    let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
    let [left, right] = joycons();
    a.connect(&server, &options, &left);
    a.connect(&server, &options, &right);
    let paired = a.busid(1);
    assert_eq!(a.busid(2), paired, "an automatic pair");

    // A right half that chose the left takes the automatic one's place.
    let chooser = pad(3, 0x2007, "Joy-Con (R)");
    patch_device(
        &options,
        &chooser,
        &json!({"joycon_partner": blueteeth::web::model::address_text(&left.address)}),
    );
    b.connect(&server, &options, &chooser);
    assert_eq!(b.busid(3), paired);
    assert_eq!(partner(&options, &left), Some(chooser.address));
    // The displaced half is plugged in again by its node, waiting alone.
    a.settle(&server, &options);
    assert_ne!(a.busid(2), paired);
    assert_eq!(partner(&options, &right), None);

    // A choice works both ways: a left half on automatic joins the
    // right half that chose it, not the more recent waiting one.
    let wanted = pad(4, 0x2006, "Joy-Con (L)");
    let waiting = pad(5, 0x2007, "Joy-Con (R)");
    let choosing = pad(6, 0x2007, "Joy-Con (R)");
    patch_device(
        &options,
        &choosing,
        &json!({"joycon_partner": blueteeth::web::model::address_text(&wanted.address)}),
    );
    a.connect(&server, &options, &choosing);
    b.connect(&server, &options, &waiting);
    assert_ne!(
        b.busid(5),
        a.busid(2),
        "it didn't join the other waiting right half: both right"
    );
    b.connect(&server, &options, &wanted);
    assert_eq!(b.busid(4), a.busid(6));
    assert_eq!(partner(&options, &wanted), Some(choosing.address));
}

#[test]
fn a_partner_change_re_pairs_at_once_across_nodes() {
    let (server, options) = (Server::new(), options());
    let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
    let [left, right] = joycons();
    let other = pad(3, 0x2007, "Joy-Con (R)");
    a.connect(&server, &options, &left);
    b.connect(&server, &options, &right);
    b.connect(&server, &options, &other);
    let paired = a.busid(1);
    assert_eq!(b.busid(2), paired, "a pair through two nodes");
    assert_ne!(b.busid(3), paired, "waiting alone");
    let waiting = b.busid(3);

    patch_device(
        &options,
        &left,
        &json!({"joycon_partner": blueteeth::web::model::address_text(&other.address)}),
    );
    assert_eq!(a.presenting.changed(&options), vec![1]);
    a.settle(&server, &options);
    assert_eq!(a.busid(1), waiting, "joined the one it chose");
    b.settle(&server, &options);
    assert_ne!(b.busid(2), paired, "its old partner: plugged in again");
    assert_ne!(b.busid(2), waiting);
    assert_eq!(partner(&options, &left), Some(other.address));
    assert_eq!(partner(&options, &right), None);

    // Back to automatic: both are plugged in again, and stay together
    // (not the more recently connected right half that waits).
    patch_device(&options, &left, &json!({"joycon_partner": ""}));
    a.settle(&server, &options);
    b.settle(&server, &options);
    assert_eq!(partner(&options, &left), Some(other.address));
    assert_eq!(a.busid(1), b.busid(3));
    assert_ne!(a.busid(1), waiting, "a fresh device");
}

#[test]
fn single_and_pair_apply_at_once_across_nodes() {
    let (server, options) = (Server::new(), options());
    let (mut a, mut b) = (TestNode::new("A"), TestNode::new("B"));
    let [left, right] = joycons();
    let spare = pad(4, 0x2007, "Joy-Con (R)");
    a.connect(&server, &options, &left);
    b.connect(&server, &options, &right);
    b.connect(&server, &options, &spare);
    let paired = a.busid(1);
    assert_eq!(b.busid(2), paired);

    // Pair → single: the pair splits; the other half joins the waiting
    // right half, by the automatic rule.
    patch_device(&options, &right, &json!({"joycon": "single"}));
    b.settle(&server, &options);
    a.settle(&server, &options);
    assert_ne!(b.busid(2), paired);
    assert_eq!(a.busid(1), b.busid(4));
    assert_eq!(partner(&options, &left), Some(spare.address));
    assert_eq!(partner(&options, &right), None);

    // Single → pair: no half is free, so it waits alone.
    patch_device(&options, &right, &json!({"joycon": "pair"}));
    let single = b.busid(2);
    b.settle(&server, &options);
    a.settle(&server, &options);
    assert_ne!(b.busid(2), single);
    assert_ne!(b.busid(2), a.busid(1));
    // Its old partner, freed, joins it.
    patch_device(&options, &spare, &json!({"joycon": "single"}));
    b.settle(&server, &options);
    a.settle(&server, &options);
    assert_eq!(a.busid(1), b.busid(2));
    assert_eq!(partner(&options, &left), Some(right.address));
}

#[test]
fn a_disconnect_after_reconnect_bluetooth_is_held_whatever_the_reason() {
    let (server, options) = (Server::new(), options());
    let (outputs, sent) = mpsc::channel();
    let mut presenting = Presenting::default();
    let dev = ds4();
    let shared = &options.shared;
    shared.node_attached(NODE, outputs.clone());
    shared
        .model()
        .node_found(NODE, blueteeth::web::model::Link::Usb);
    shared.model().node_hello(NODE, [0, 11, 1], 1, 4);
    connect(&mut presenting, &server, &options, &dev, &outputs);
    let _ = take_quiet(&sent);

    let address = blueteeth::web::model::address_text(&dev.address);
    shared.reconnect_bluetooth(&address).unwrap();
    assert_eq!(
        sent.try_recv().unwrap(),
        Message::DevDrop {
            address: dev.address
        }
    );
    // 0x13: the remote ended it, which otherwise isn't held.
    presenting.disconnected(&server, &options, NODE, 0, 0x13);
    assert!(presenting.devices.is_empty());
    assert_eq!(lock_grace(&options.grace).len(), 1, "held");

    // Without asking first, the same reason isn't held.
    let other = pad(3, 0x09CC, "Wireless Controller");
    connect(&mut presenting, &server, &options, &other, &outputs);
    presenting.disconnected(&server, &options, NODE, 3, 0x13);
    assert_eq!(lock_grace(&options.grace).len(), 1, "released");
}

#[test]
fn a_held_device_comes_back_as_it_is_now_chosen_to_be_presented() {
    let (server, options) = (Server::new(), options());
    let mut node = TestNode::new("A");
    let dev = pad(0, 0x2009, "Pro Controller");
    let mut park = || {
        node.connect(&server, &options, &dev);
        node.presenting
            .disconnected(&server, &options, "A", dev.dev, 0x08);
        lock_grace(&options.grace).take(&dev.address).unwrap()
    };
    let choices = || choices_for(&options, &dev);
    let outputs = mpsc::channel().0;

    assert!(resume("A", &dev, park(), &outputs, &choices()).is_ok());

    let parked = park();
    patch_device(&options, &dev, &json!({"presentation": "xbox360"}));
    assert!(
        resume("A", &dev, parked, &outputs, &choices()).is_err(),
        "plugged in afresh"
    );
}

#[test]
fn a_device_already_on_another_node_isnt_kept_by_the_old_one() {
    let (server, options) = (Server::new(), options());
    let mut a = TestNode::new("A");
    let mut b = TestNode::new("B");
    let dev = ds4();

    // The ordinary roam: A notices first, keeps it, B takes it back.
    a.connect(&server, &options, &dev);
    a.presenting
        .disconnected(&server, &options, "A", dev.dev, 0x08);
    assert_eq!(lock_grace(&options.grace).len(), 1, "kept");
    let _ = lock_grace(&options.grace).take(&dev.address);

    // B announces it before A notices it left: A's copy goes at once,
    // or Windows would see two controllers for the grace period.
    a.connect(&server, &options, &dev);
    b.connect(&server, &options, &dev);
    a.presenting
        .disconnected(&server, &options, "A", dev.dev, 0x08);
    assert!(lock_grace(&options.grace).is_empty(), "not kept");
    assert!(b.presenting.devices.contains_key(&dev.dev));
    let device = options
        .shared
        .model()
        .devices
        .iter()
        .find(|d| d.address == blueteeth::web::model::address_text(&dev.address))
        .cloned()
        .unwrap();
    assert!(device.connected);
    assert_eq!(device.node.as_deref(), Some("B"));
}

/// What only the tests with a script for `usbip` need.
#[cfg(unix)]
use {
    super::servers::wait_until,
    crate::attach::{run_attacher, run_unplugger, Attach},
    std::path::{Path, PathBuf},
    std::thread,
    std::time::{Duration, Instant},
};

/// An `Attach` whose `usbip` is a script that writes what it's asked to
/// `log` as it starts and ends, taking a while over each.
#[cfg(unix)]
fn slow_usbip(dir: &Path) -> (Attach, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let (script, log) = (dir.join("usbip"), dir.join("log"));
    let text = format!(
        "#!/bin/sh\necho \"start $*\" >> {log}\nsleep 0.3\necho \"end $*\" >> {log}\n\
         case \"$*\" in *--terse*) echo 7;; esac\n",
        log = log.display()
    );
    std::fs::write(&script, text).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let attach = Attach {
        usbip: Some(script),
        ..options().attach
    };
    (attach, log)
}

#[cfg(unix)]
#[test]
fn unplugging_never_holds_up_a_node_and_ends_before_the_next_goes_in() {
    let dir = std::env::temp_dir().join(format!("blueteeth-unplug-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (attach, log) = slow_usbip(&dir);
    let mut options = options();
    options.attach = attach.clone();
    let server = Server::new();
    let (outputs, sent) = mpsc::channel();
    let mut presenting = Presenting::default();
    let dev = ds4();
    connect(&mut presenting, &server, &options, &dev, &outputs);
    let old = presenting.devices[&dev.dev].0.clone();
    let old_relay = presenting.held[&dev.dev].relay.sender();
    let shared = options.shared.clone();
    let attaching = (server.clone(), attach.clone());
    thread::spawn(move || run_attacher(&attaching.0, &attaching.1, &shared));
    let unplugging = (server.clone(), attach.clone());
    thread::spawn(move || run_unplugger(&unplugging.0, &unplugging.1));
    wait_until("the first is attached", || {
        attach.ports.lock().unwrap().contains_key(old.busid())
    });
    let _ = take_quiet(&sent);

    // Plugged in afresh, as a changed setting does on the node's thread.
    let began = Instant::now();
    presenting.rebuild(&server, &options, NODE, &[dev.dev], &outputs);
    let took = began.elapsed();
    assert!(took < Duration::from_millis(250), "usbip wasn't waited for");
    let new = presenting.devices[&dev.dev].0.clone();
    assert_ne!(new.busid(), old.busid());
    // The old one takes nothing more to the controller.
    let _ = take_quiet(&sent);
    let _ = old_relay.send(Message::OutputReport {
        dev: dev.dev,
        report_type: 2,
        report: vec![9],
    });
    assert!(take_quiet(&sent).is_empty());
    wait_until("the new one is attached", || {
        attach.ports.lock().unwrap().contains_key(new.busid())
    });
    assert!(attach.plugs.wait_unplugged(Duration::ZERO));

    let log = std::fs::read_to_string(log).unwrap();
    let at = |what: &str| log.find(what).unwrap_or_else(|| panic!("{what}: {log}"));
    let attached = |busid: &str| format!("attach -r 127.0.0.1 -b {busid} --once");
    assert!(at(&format!("end {}", attached(old.busid()))) < at("start detach -p 7"));
    let stopped = format!("end attach -r 127.0.0.1 -b {} --stop", old.busid());
    assert!(at(&stopped) < at(&format!("start {}", attached(new.busid()))));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_joycon_pair_is_never_held_even_after_reconnect_bluetooth() {
    let (server, options) = (Server::new(), options());
    let (outputs, _sent) = mpsc::channel();
    let mut presenting = Presenting::default();
    let shared = &options.shared;
    shared.node_attached(NODE, outputs.clone());
    shared
        .model()
        .node_found(NODE, blueteeth::web::model::Link::Usb);
    shared.model().node_hello(NODE, [0, 11, 2], 1, 4);
    let [left, right] = joycons();
    connect(&mut presenting, &server, &options, &left, &outputs);
    connect(&mut presenting, &server, &options, &right, &outputs);
    let address = blueteeth::web::model::address_text(&left.address);
    shared.reconnect_bluetooth(&address).unwrap();
    presenting.disconnected(&server, &options, NODE, 1, 0x16);
    assert!(lock_grace(&options.grace).is_empty());
}
