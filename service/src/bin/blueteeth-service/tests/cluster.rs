//! Several servers on this PC's loopback, with nodes that aren't real: joining,
//! sharing, routing and moving devices.

use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use blueteeth::computers::{JoinCode, Target};
use blueteeth::hex::address_text as address;
use blueteeth::server::Server;
use blueteeth::traits::Traits;
use blueteeth::tunnel::keys::KeyStore;
use blueteeth::tunnel::message::{
    AudioFormat, DevConnected, IdSource, Message, Transport, Watched,
};
use blueteeth::tunnel::net::{self, NodeKey};
use blueteeth::web::model::Link;
use blueteeth::web::settings::Config;
use blueteeth::web::{http, Shared};
use serde_json::json;

use super::servers::{wait_until, Computer, FakeNode, Slot, SlotNode, NODE_SERIAL};
use super::{connect, connect_on, ds4, pad, patch_device, NODE};
use crate::active::usb_contact;
use crate::grace::lock_grace;
use crate::options::load_settings;
use crate::presenting::Presenting;

#[test]
fn a_linked_node_follows_new_keys_and_is_never_cut_off() {
    let main = Computer::new("rkmain", true);
    let desk = Computer::new("rkdesk", true);
    let lost = Computer::new("rklost", true);
    let hub = |c: &Computer| c.shared().computers().clone();
    let public =
        |c: &Computer| blueteeth::signing::public_key(&c.keys.dir().join("signing")).unwrap();
    let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    for other in [&desk, &lost] {
        let (code, _) = hub(&main).open_code().unwrap();
        hub(other).join(main.listener.local_addr(), &code).unwrap();
    }
    wait_until("three slots, the same everywhere", || {
        let slots =
            |c: &Computer| -> Vec<_> { hub(c).members().values().map(|m| m.slot).collect() };
        let mine = slots(&main);
        mine.len() == 3
            && mine.iter().all(Option::is_some)
            && slots(&desk) == mine
            && slots(&lost) == mine
    });
    let node = SlotNode::start(
        vec![main.listener.local_addr()],
        (0, *node_key.as_bytes(), public(&main)),
    );
    wait_until("every server's keys on the node", || {
        node.has(&main) && node.has(&desk) && node.has(&lost)
    });

    // One server is lost while main holds the node: all make new keys, and
    // the node has them at once, and nothing of the lost one's.
    let lost_id = hub(&lost).this().0;
    let lost_slot = usize::from(lost.keys.own_slot());
    assert!(hub(&main).remove_member(&lost_id, true).is_some());
    wait_until("the new keys of the two that stay, and only those", || {
        // ...and the one every server shares.
        node.has(&main) && node.has(&desk) && node.in_use() == 3
    });
    assert!(matches!(
        node.slots.lock().unwrap()[lost_slot],
        Slot::Disabled(_)
    ));
    wait_until("linked with the new keys", || {
        node.linked_to(main.listener.local_addr())
    });
    assert!(main.keys.old_keys(NODE_SERIAL).is_empty());

    // New keys while it isn't linked: it comes back with the ones it has.
    node.stop.store(true, Ordering::Relaxed);
    wait_until("main lost the node", || {
        main.shared()
            .model()
            .node_link(NODE_SERIAL)
            .is_none_or(|(_, f)| f.is_none())
    });
    hub(&main).rotate_own().unwrap();
    hub(&main).rotate_own().unwrap();
    let (slot, key, signing) = node
        .slots
        .lock()
        .unwrap()
        .iter()
        .enumerate()
        .find_map(|(n, s)| match s {
            Slot::InUse(key, signing) if *signing != public(&desk) => {
                Some((u8::try_from(n).unwrap(), *key, *signing))
            }
            _ => None,
        })
        .unwrap();
    let back = SlotNode::start(vec![main.listener.local_addr()], (slot, key, signing));
    wait_until("the node back, with main's new keys", || {
        back.has(&main) && back.linked_to(main.listener.local_addr())
    });
    back.drop_link();
    wait_until("and linked with them", || {
        main.keys.old_keys(NODE_SERIAL).is_empty()
            && back
                .linked
                .lock()
                .unwrap()
                .is_some_and(|(slot, _)| slot == main.keys.own_slot())
    });
    drop(back);
    main.close();
    desk.close();
    lost.close();
}

#[test]
fn a_node_let_go_to_its_home_server_isnt_taken_back_meanwhile() {
    let main = Computer::new("hmmain", true);
    let desk = Computer::new("hmdesk", true);
    let hub = |c: &Computer| c.shared().computers().clone();
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    let desk_id = hub(&desk).this().0;
    let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let at = main.listener.local_addr();
    let on_main = || {
        let model = main.shared().model();
        model
            .nodes
            .iter()
            .any(|n| n.serial == NODE_SERIAL && n.plugged_in)
    };
    let node = FakeNode::connect(at, &key);
    wait_until("main has the node", on_main);
    wait_until("the desk is linked", || {
        hub(&main).leaves_for_home(NODE_SERIAL, Some(desk_id.as_str()))
    });
    let home = |id: Option<&str>| {
        main.shared()
            .edit_settings_anyway(|c| c.set_node_home(NODE_SERIAL, id));
    };
    home(Some(&desk_id));
    wait_until("main lets it go", || !on_main());
    // It calls the last address every 3 s, and listens for another
    // server's beacon only after 10 s without a link.
    for _ in 0..3 {
        assert!(net::connect_as_node(at, NODE_SERIAL, &key).is_err());
    }
    home(None);
    let back = FakeNode::connect(at, &key);
    wait_until("with no home, main takes it", on_main);
    drop((node, back));
    main.close();
    desk.close();
}

#[test]
fn a_paused_server_shares_nothing_until_its_resumed_but_stays_managed() {
    let main = Computer::new("psmain", true);
    let desk = Computer::new("psdesk", true);
    let hub = |c: &Computer| c.shared().computers().clone();
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    let (main_id, desk_id) = (hub(&main).this().0, hub(&desk).this().0);
    let rumble = |c: &Computer| c.shared().config().settings.controllers.rumble;
    let set = |c: &Computer, v: u8| c.settings(&json!({"controllers": {"rumble": v}}));
    let slots = |c: &Computer| c.shared().config().settings.players.slots;
    wait_until("the desk shares main's settings", || {
        set(&main, 40);
        rumble(&desk) == 40
    });
    let member = |on: &Computer, id: &str| {
        let state = on.shared().state_now();
        let members = state["computers"]["cluster"]["members"].as_array().unwrap();
        members.iter().find(|m| m["id"] == id).cloned().unwrap()
    };
    let pad = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
    let plays_at = |on: &Computer, id: &str| {
        let mut config = on.shared().config().clone();
        config.settings.computers.default = id.to_owned();
        hub(on).target(&config, &pad, Instant::now())
    };
    assert_eq!(plays_at(&main, &desk_id), Target::On(desk_id.clone()));

    // Paused from main: the desk hears of it, and so does its window.
    assert!(hub(&main).set_paused("RC00000000000000", true).is_err());
    hub(&main).set_paused(&desk_id, true).unwrap();
    wait_until("the desk knows it's paused", || hub(&desk).paused());
    assert_eq!(member(&desk, &desk_id)["paused"], true);
    assert_eq!(member(&main, &desk_id)["paused"], true);
    assert_eq!(member(&main, &main_id)["paused"], false);
    set(&main, 50);
    desk.settings(&json!({"players": {"slots": 6}}));
    thread::sleep(Duration::from_secs(4));
    assert_eq!((rumble(&main), rumble(&desk)), (50, 40), "not shared");
    assert_ne!(slots(&main), 6, "nor the other way");
    assert_eq!(plays_at(&main, &desk_id), Target::Here, "as if it were off");
    assert_eq!(plays_at(&desk, &main_id), Target::Here);
    // Main takes its nodes on Wi-Fi, and doesn't let go of its own.
    assert!(hub(&desk).leaves_for_home(NODE_SERIAL, None));
    assert!(!hub(&main).leaves_for_home(NODE_SERIAL, None));
    // Its link is up, and it can still be seen and asked.
    assert_eq!(member(&main, &desk_id)["state"], "connected");
    assert_eq!(
        member(&main, &desk_id)["version"],
        env!("CARGO_PKG_VERSION")
    );

    // Resumed, on the desk itself: both sides' changes are shared.
    hub(&desk).set_paused(&desk_id, false).unwrap();
    wait_until("shared again", || {
        !hub(&main).link_paused(&desk_id) && rumble(&desk) == 50 && slots(&main) == 6
    });
    assert_eq!(plays_at(&main, &desk_id), Target::On(desk_id.clone()));

    // The desk plays no devices, said on main: neither sends any there.
    let pad_text = address(&pad);
    main.shared()
        .patch_device(&pad_text, &json!({"computer": desk_id}), "test")
        .unwrap();
    main.settings(&json!({"computers": {"default": desk_id}}));
    main.shared().set_server_plays(&desk_id, false).unwrap();
    wait_until("the desk knows it plays none", || {
        !hub(&desk).plays_devices("this")
            && desk.shared().config().settings.computers.default == main_id
    });
    assert_eq!(main.shared().config().settings.computers.default, "this");
    assert_eq!(main.shared().config().device(&pad_text).computer, "default");
    assert_eq!(member(&desk, &desk_id)["plays_devices"], false);
    assert_eq!(plays_at(&main, &desk_id), Target::Here, "an older choice");
    assert_eq!(plays_at(&desk, "this"), Target::On(main_id.clone()));
    let refused = main
        .shared()
        .patch_device(&pad_text, &json!({"computer": desk_id}), "test")
        .unwrap_err();
    assert_eq!(refused.status, 409);
    assert!(desk.shared().check_plays("this").is_err());
    let last = main.shared().set_server_plays(&main_id, false);
    assert_eq!(last.unwrap_err().status, 409, "one has to play");
    // Allowed again, on the desk.
    desk.shared().set_server_plays(&desk_id, true).unwrap();
    wait_until("main knows it plays again", || {
        plays_at(&main, &desk_id) == Target::On(desk_id.clone())
    });
    main.close();
    desk.close();
}

#[test]
fn a_node_that_was_off_when_a_server_joined_links_to_it() {
    let main = Computer::new("shmain", true);
    let hub = |c: &Computer| c.shared().computers().clone();
    let public =
        |c: &Computer| blueteeth::signing::public_key(&c.keys.dir().join("signing")).unwrap();
    let join = |other: &Computer| {
        let (code, _) = hub(&main).open_code().unwrap();
        hub(other).join(main.listener.local_addr(), &code).unwrap();
    };
    let desk = Computer::new("shdesk", true);
    join(&desk);
    let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let address = main.listener.local_addr();
    let node = SlotNode::start(vec![address], (0, *node_key.as_bytes(), public(&main)));
    let shared = |node: &SlotNode| match &node.slots.lock().unwrap()[7] {
        Slot::InUse(key, signing) => Some((7, *key, *signing)),
        _ => None,
    };
    wait_until("the shared key on the node", || {
        shared(&node).is_some() && node.has(&desk)
    });
    let kept = shared(&node).unwrap();
    // Off; then another server joins, which it has never been linked to.
    node.stop.store(true, Ordering::Relaxed);
    drop(node);
    let den = Computer::new("shden", true);
    join(&den);
    wait_until("the den knows the node", || {
        !den.keys.shared_serials().is_empty()
    });
    assert!(
        den.keys.key(NODE_SERIAL).unwrap().is_none(),
        "never held it"
    );

    let node = SlotNode::start(vec![den.listener.local_addr()], kept);
    wait_until("linked to the den, with keys of its own", || {
        node.linked_to(den.listener.local_addr()) && node.has(&den)
    });
    den.close();
    main.close();
    desk.close();
}

#[test]
fn a_node_removed_on_one_server_is_gone_from_every_server_and_set_up_again_by_usb() {
    use blueteeth::web::model::Link as ModelLink;
    let main = Computer::new("rmmain", true);
    let desk = Computer::new("rmdesk", true);
    let hub = |c: &Computer| c.shared().computers().clone();
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    let (main_id, _) = hub(&main).this();
    let window = |c: &Computer| http::Window::new(c.options.shared.clone(), "t".repeat(32), 47_800);
    let ask = |w: &http::Window, method: &str, url: &str| {
        let request = http::Incoming {
            method: method.into(),
            url: url.into(),
            headers: vec![
                ("Host".into(), "127.0.0.1:47800".into()),
                (http::TOKEN_HEADER.into(), "t".repeat(32)),
            ],
            body: Vec::new(),
            body_too_large: false,
            passed_on: false,
        };
        match w.handle(&request) {
            http::Reply::Answer(a) => (a.status, String::from_utf8_lossy(&a.body).into_owned()),
            http::Reply::Events => (0, String::new()),
        }
    };
    let (main_window, desk_window) = (window(&main), window(&desk));
    let listed = |w: &http::Window| {
        let state = w.state_json();
        state["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["serial"] == NODE_SERIAL)
    };
    let forget = format!("/api/v1/nodes/{NODE_SERIAL}/forget");

    // Main holds the node over Wi-Fi; the desk has an old key for it, and
    // the owner named it (a setting every server has).
    let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    desk.keys.key_or_new(NODE_SERIAL).unwrap();
    main.shared()
        .edit_settings_anyway(|c| c.set_node_name(NODE_SERIAL, Some("Den")));
    let node = FakeNode::connect(main.listener.local_addr(), &node_key);
    wait_until("main holds it, and the desk lists it and its name", || {
        main.shared()
            .model()
            .nodes
            .iter()
            .any(|n| n.serial == NODE_SERIAL && n.plugged_in)
            && hub(&desk).known_nodes() == [NODE_SERIAL]
            && desk.shared().config().nodes.contains_key(NODE_SERIAL)
            && desk_window.state_json()["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| {
                    n["serial"] == NODE_SERIAL
                        && n["held_by"]["id"] == main_id
                        && n["plugged_in"] == true
                })
    });

    // Its entry removed while the session runs: its next PONG puts it right.
    main.shared()
        .model()
        .nodes
        .retain(|n| n.serial != NODE_SERIAL);
    wait_until("it shows online again", || {
        main.shared()
            .model()
            .nodes
            .iter()
            .any(|n| n.serial == NODE_SERIAL && n.plugged_in && n.link == ModelLink::Wifi)
    });

    // Main's own adapters, asked of the desk's window.
    let (status, text) = ask(
        &desk_window,
        "GET",
        &format!("/api/v1/computers/{main_id}/adapters"),
    );
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("supported"), "{text}");
    let stranger = format!("/api/v1/computers/{}/adapters", "0".repeat(main_id.len()));
    assert_ne!(ask(&desk_window, "GET", &stranger).0, 200);

    // Asked of the desk's window: passed on to main, which ends the
    // session first.
    let (status, text) = ask(&desk_window, "POST", &forget);
    assert_eq!(status, 200, "{text}");
    wait_until("its session ended", || {
        node.stopped.lock().unwrap().is_some()
    });
    for c in [&main, &desk] {
        wait_until(
            "gone from the settings, the keys and the cluster's list",
            || {
                !c.keys.has_node_files(NODE_SERIAL)
                    && hub(c).known_nodes().is_empty()
                    && !c.shared().config().nodes.contains_key(NODE_SERIAL)
                    && c.shared()
                        .model()
                        .nodes
                        .iter()
                        .all(|n| n.serial != NODE_SERIAL)
            },
        );
    }
    // And it stays gone from both windows (no offline entry, no status
    // from before it), also after the servers have talked again.
    thread::sleep(Duration::from_secs(5));
    assert!(!listed(&main_window) && !listed(&desk_window));
    assert!(hub(&main).known_nodes().is_empty() && hub(&desk).known_nodes().is_empty());
    assert_eq!(
        ask(&main_window, "POST", &forget).0,
        404,
        "nothing to remove now"
    );

    // Plugged into the desk by USB and set up afresh: it is listed again
    // with the new key, which the removal of before never takes.
    let fresh = NodeKey::generate().unwrap();
    desk.shared()
        .model()
        .node_found(NODE_SERIAL, ModelLink::Usb);
    usb_contact(&desk.options, NODE_SERIAL);
    desk.keys.set_key(NODE_SERIAL, &fresh).unwrap();
    wait_until("listed on both servers again", || {
        hub(&main).known_nodes() == [NODE_SERIAL] && hub(&desk).known_nodes() == [NODE_SERIAL]
    });
    thread::sleep(Duration::from_secs(3));
    assert_eq!(
        desk.keys.key(NODE_SERIAL).unwrap(),
        Some(fresh),
        "the new key stays"
    );
    assert!(listed(&desk_window) && listed(&main_window));
    // On USB it can't be removed from any window until it's unplugged.
    let (status, text) = ask(&main_window, "POST", &forget);
    assert_eq!(status, 409, "{text}");
    assert!(text.contains("Unplug the node"), "{text}");
    main.close();
    desk.close();
}

#[test]
fn a_settings_file_that_cant_be_read_is_kept_beside_the_next() {
    let dir = std::env::temp_dir().join(format!("blueteeth-badtoml-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    for n in ["config.toml.bad", "config.toml.bad-2"] {
        std::fs::write(&path, format!("[players\nslots = 8 # {n}")).unwrap();
        let (config, saved_to) = load_settings(Some(path.clone()));
        assert_eq!(config, Config::default());
        assert_eq!(saved_to, Some(path.clone()));
        assert!(!path.exists());
        assert!(std::fs::read_to_string(dir.join(n)).unwrap().contains(n));
    }
    // None there at all: nothing to keep.
    let (_, saved_to) = load_settings(Some(path.clone()));
    assert_eq!(saved_to, Some(path));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn servers_that_missed_their_introduction_are_linked_later() {
    let main = Computer::new("mend-main", false);
    let desk = Computer::new("mend-desk", false);
    let den = Computer::new("mend-den", false);
    let hub = |c: &Computer| c.shared().computers().clone();
    for joining in [&desk, &den] {
        let (code, _) = hub(&main).open_code().unwrap();
        hub(joining)
            .join(main.listener.local_addr(), &code)
            .unwrap();
    }
    let ((desk_id, _), (den_id, _)) = (hub(&desk).this(), hub(&den).this());
    let linked = || {
        desk.keys.computer_key(&den_id).unwrap().is_some()
            && den.keys.computer_key(&desk_id).unwrap().is_some()
    };
    let member = |on: &Computer, id: &str| {
        hub(on)
            .members()
            .get(id)
            .is_some_and(|m| !m.removed && m.slot.is_some())
    };
    wait_until("all three linked", || {
        linked() && member(&desk, &den_id) && member(&den, &desk_id)
    });

    // As if that introduction had failed: both are members, without a link.
    hub(&desk).remove(&den_id);
    hub(&den).remove(&desk_id);
    assert!(!linked());
    hub(&main).set_mend_after(Duration::from_millis(500));
    wait_until("linked again, through main", linked);
    assert!(member(&desk, &den_id) && member(&den, &desk_id));
    for c in [main, desk, den] {
        c.close();
    }
}

#[test]
fn a_cluster_claims_slots_introduces_members_and_keeps_node_slots() {
    use blueteeth::computers::cluster::{fingerprint, SlotUse};
    use blueteeth::tunnel::message::{SlotInfo, SLOT_COUNT};
    let main = Computer::new("c3main", true);
    let desk = Computer::new("c3desk", false);
    let den = Computer::new("c3den", false);
    let hub = |c: &Computer| c.shared().computers().clone();
    let public =
        |c: &Computer| blueteeth::signing::public_key(&c.keys.dir().join("signing")).unwrap();
    let slot_of = |on: &Computer, id: &str| hub(on).members().get(id).and_then(|m| m.slot);
    // Main held a node before clusters.
    let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let (main_id, _) = hub(&main).this();

    // The desk joins: each claims its own slot (main keeps 0).
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    let (desk_id, _) = hub(&desk).this();
    wait_until("both slots claimed", || {
        let (a, b) = (slot_of(&main, &main_id), slot_of(&main, &desk_id));
        a.is_some() && b.is_some() && a != b && slot_of(&desk, &desk_id) == b
    });
    assert_eq!(main.keys.own_slot(), 0, "main kept its slot");

    // The den joins through main and is introduced to the desk; joining
    // again while in the cluster is refused.
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&den).join(main.listener.local_addr(), &code).unwrap();
    let (den_id, _) = hub(&den).this();
    let (code, _) = hub(&desk).open_code().unwrap();
    assert!(hub(&den).join(desk.listener.local_addr(), &code).is_err());
    hub(&desk).cancel_code();
    wait_until("the den and the desk linked", || {
        desk.keys.computer_key(&den_id).unwrap().is_some()
            && den.keys.key(&desk_id).unwrap().is_some()
    });
    wait_until("three slots, the same everywhere", || {
        let slots: Vec<_> = [&main_id, &desk_id, &den_id]
            .iter()
            .map(|id| slot_of(&main, id))
            .collect();
        slots.iter().all(Option::is_some)
            && slots[0] != slots[1]
            && slots[1] != slots[2]
            && slots[0] != slots[2]
            && [&desk, &den].iter().all(|c| {
                [&main_id, &desk_id, &den_id]
                    .iter()
                    .all(|id| slot_of(c, id) == slot_of(&main, id))
            })
    });
    let desk_slot = slot_of(&main, &desk_id).unwrap();
    let den_slot = slot_of(&main, &den_id).unwrap();

    // A node with only main's slot: main fills the desk's and the
    // den's, with their keys.
    let node = FakeNode::connect(main.listener.local_addr(), &node_key);
    let report = |slots: &[(u8, [u8; 8], [u8; 8])]| {
        let mut all = [SlotInfo::EMPTY; SLOT_COUNT];
        for (n, link, signing) in slots {
            all[usize::from(*n)] = SlotInfo {
                state: 1,
                counter: 1,
                changed_by: 0,
                link_fingerprint: *link,
                signing_fingerprint: *signing,
            };
        }
        Message::Slots {
            link_slot: 0,
            slots: Box::new(all),
        }
    };
    let main_entry = (
        0,
        fingerprint(node_key.as_bytes()),
        fingerprint(&public(&main)),
    );
    let wait_for = |what: &str, want: &dyn Fn(&Message) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
            if let Ok(m) = node.got.recv_timeout(Duration::from_millis(50)) {
                if want(&m) {
                    return m;
                }
            }
        }
    };
    wait_until("the node linked to main", || {
        main.shared()
            .model()
            .node_link(NODE_SERIAL)
            .is_some_and(|(_, firmware)| firmware.is_some())
    });
    node.give(report(&[main_entry]));
    let mut filled = std::collections::BTreeMap::new();
    while filled.len() < 2 {
        if let Message::SlotSet { slot, keys } =
            // The one every server shares comes too, from main itself.
            wait_for(
                "the fills",
                &|m| matches!(m, Message::SlotSet { slot, .. } if *slot != 7),
            )
        {
            filled.insert(slot, keys.as_bytes().to_vec());
        }
    }
    for (computer, slot) in [(&desk, desk_slot), (&den, den_slot)] {
        let bytes = &filled[&slot];
        let link = computer.keys.key(NODE_SERIAL).unwrap().unwrap();
        assert_eq!(&bytes[..32], link.as_bytes(), "its link key");
        assert_eq!(&bytes[32..], public(computer).as_slice(), "its signing key");
    }
    // The desk's window shows main's node, held by main, and passes a
    // node action on to main, which answers as its own window would.
    let window = |c: &Computer| http::Window::new(c.options.shared.clone(), "t".repeat(32), 47_800);
    let ask = |w: &http::Window, method: &str, url: &str| {
        let request = http::Incoming {
            method: method.into(),
            url: url.into(),
            headers: vec![
                ("Host".into(), "127.0.0.1:47800".into()),
                (http::TOKEN_HEADER.into(), "t".repeat(32)),
            ],
            body: Vec::new(),
            body_too_large: false,
            passed_on: false,
        };
        match w.handle(&request) {
            http::Reply::Answer(a) => (a.status, String::from_utf8_lossy(&a.body).into_owned()),
            http::Reply::Events => (0, String::new()),
        }
    };
    let (main_window, desk_window) = (window(&main), window(&desk));
    wait_until("main's node in the desk's window", || {
        let state = desk_window.state_json();
        state["nodes"].as_array().unwrap().iter().any(|n| {
            n["serial"] == NODE_SERIAL && n["plugged_in"] == true && n["held_by"]["id"] == main_id
        })
    });
    let url = format!("/api/v1/nodes/{NODE_SERIAL}/identify");
    let direct = ask(&main_window, "POST", &url);
    assert_eq!(ask(&desk_window, "POST", &url), direct, "passed on to main");
    let alone = ask(
        &window(&den),
        "POST",
        "/api/v1/nodes/0000000000000000/identify",
    );
    assert_ne!(alone, direct, "an unknown node is answered here");
    // Only node actions are run for another server.
    let refused = hub(&desk).forward_request(&main_id, "PATCH", "/api/v1/settings", b"{}");
    assert_eq!(refused.map(|(status, _)| status), Ok(403));
    // Upgrading is passed on too (this test program wasn't installed, so
    // main says it can't), but not upgrading every server.
    wait_until("main says whether it can be upgraded", || {
        let all = hub(&desk).remote_status();
        all.iter()
            .any(|(id, _, s)| *id == main_id && s["upgrade"]["why_not"].is_string())
    });
    let (status, said) = hub(&desk)
        .forward_request(&main_id, "POST", "/api/v1/upgrade", b"{}")
        .unwrap();
    let said = String::from_utf8_lossy(&said).into_owned();
    assert_eq!(status, 409, "{said}");
    assert!(said.contains("Blueteeth"), "{said}");
    let refused = hub(&desk).forward_request(&main_id, "POST", "/api/v1/upgrade/all", b"{}");
    assert_eq!(refused.map(|(status, _)| status), Ok(403));
    // A sign-in code main shows signs a browser in at the desk, once.
    for window in [&main_window, &desk_window] {
        window.lan().set_status(
            blueteeth::web::lan::Status {
                running: true,
                names: vec!["192.0.2.1".into()],
                ..blueteeth::web::lan::Status::default()
            },
            None,
        );
    }
    let sign_in = |w: &http::Window, code: &str| {
        let request = http::Incoming {
            method: "POST".into(),
            url: "/api/v1/lan/sign-in".into(),
            headers: vec![
                ("Host".into(), "192.0.2.1:47801".into()),
                ("Origin".into(), "https://192.0.2.1:47801".into()),
            ],
            body: json!({ "code": code }).to_string().into_bytes(),
            body_too_large: false,
            passed_on: false,
        };
        match w.handle_lan(&request, "192.0.2.9".parse().unwrap()) {
            http::Reply::Answer(a) => (a.status, String::from_utf8_lossy(&a.body).into_owned()),
            http::Reply::Events => (0, String::new()),
        }
    };
    let (status, shown) = ask(&main_window, "POST", "/api/v1/lan/code");
    assert_eq!(status, 200, "{shown}");
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    let code = shown["code"].as_str().unwrap();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    let (status, said) = sign_in(&desk_window, wrong);
    assert!(status == 403 && said.contains("4 more tries"), "{said}");
    assert_eq!(sign_in(&desk_window, code).0, 200, "main's code");
    assert_eq!(desk_window.lan().sessions(SystemTime::now()).len(), 1);
    assert!(main_window.lan().sessions(SystemTime::now()).is_empty());
    let (status, said) = sign_in(&desk_window, code);
    assert!(status == 403 && said.contains("No code is open"), "{said}");

    // Node homes: main lets the node go to the desk (connected), not to
    // itself or to no one.
    assert!(hub(&main).leaves_for_home(NODE_SERIAL, Some(desk_id.as_str())));
    assert!(!hub(&main).leaves_for_home(NODE_SERIAL, Some(main_id.as_str())));
    assert!(!hub(&main).leaves_for_home(NODE_SERIAL, None));

    let entry = |computer: &Computer, slot: u8| {
        let link = computer.keys.key(NODE_SERIAL).unwrap().unwrap();
        (
            slot,
            fingerprint(link.as_bytes()),
            fingerprint(&public(computer)),
        )
    };
    let (desk_entry, den_entry) = (entry(&desk, desk_slot), entry(&den, den_slot));

    // The den is lost: removed on the desk, its slot disabled; main
    // disables it on the node and drops its link.
    let removed = hub(&desk).remove_member(&den_id, false);
    assert!(removed.is_some());
    wait_until("the den's slot disabled on main", || {
        matches!(
            hub(&main).slot_uses()[usize::from(den_slot)],
            SlotUse::Disabled { .. } // Windows refuses reading a file that's being deleted: not yet.
        ) && matches!(main.keys.computer_key(&den_id), Ok(None))
    });
    node.give(report(&[main_entry, desk_entry, den_entry]));
    wait_for(
        "the den's slot disabled",
        &|m| matches!(m, Message::SlotDisable { slot } if *slot == den_slot),
    );

    // New keys for the desk, asked from main: a new slot, the old one
    // disabled, and the node gets both changes.
    let old_public = public(&desk);
    hub(&main).rotate(&desk_id).unwrap();
    wait_until("the desk on a new slot", || {
        slot_of(&main, &desk_id).is_some_and(|s| s != desk_slot)
            && matches!(
                hub(&main).slot_uses()[usize::from(desk_slot)],
                SlotUse::Disabled { .. }
            )
    });
    assert_ne!(public(&desk), old_public, "a new signing key");
    let new_slot = slot_of(&main, &desk_id).unwrap();
    node.give(report(&[main_entry, desk_entry]));
    // The fill comes when the desk answers, so the disable may come first.
    let (mut set, mut disabled) = (false, false);
    while !(set && disabled) {
        match wait_for("the desk's new slot filled and old one disabled", &|m| {
            matches!(m, Message::SlotSet { .. } | Message::SlotDisable { .. })
        }) {
            Message::SlotSet { slot, .. } if slot == new_slot => set = true,
            Message::SlotDisable { slot } if slot == desk_slot => disabled = true,
            _ => {}
        }
    }

    // Failover: main goes away; the node links to the desk with the
    // key the desk gave it for its own slot, and the desk takes it.
    drop(node);
    wait_until("main lost the node", || {
        main.shared()
            .model()
            .node_link(NODE_SERIAL)
            .is_none_or(|(_, f)| f.is_none())
    });
    desk.settings(&json!({"network": {"wifi_nodes": true}}));
    let desk_key = desk.keys.key(NODE_SERIAL).unwrap().unwrap();
    let node = SlotNode::start(
        vec![desk.listener.local_addr()],
        (new_slot, *desk_key.as_bytes(), public(&desk)),
    );
    wait_until("the node held by the desk", || {
        desk.shared()
            .model()
            .node_link(NODE_SERIAL)
            .is_some_and(|(_, firmware)| firmware.is_some())
    });
    drop(node);

    // Main is lost: the desk removes it as compromised, disabling its
    // slot, and makes new keys itself.
    let desk_before = desk.keys.own_slot();
    let desk_public = public(&desk);
    assert!(hub(&desk).remove_member(&main_id, true).is_some());
    assert!(matches!(
        hub(&desk).slot_uses()[0],
        SlotUse::Disabled { .. }
    ));
    assert_ne!(desk.keys.own_slot(), desk_before, "the desk moved slot");
    assert_ne!(public(&desk), desk_public, "with a new signing key");
    main.close();
    desk.close();
    den.close();
}

#[test]
fn the_window_state_and_the_sharing_tick_never_wait_on_each_other() {
    // The sharing tick holds the shared table while it reads the
    // settings; the window's state must not hold the settings while it
    // reads the table (2026-12-17: the service hung).
    let main = Computer::new("dlmain", false);
    let desk = Computer::new("dldesk", false);
    let hub = |c: &Computer| c.shared().computers().clone();
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    let (desk_id, _) = hub(&desk).this();
    wait_until("the desk has a slot on main", || {
        hub(&main)
            .members()
            .get(&desk_id)
            .is_some_and(|m| m.slot.is_some())
    });
    let (done, finished) = mpsc::channel();
    for _ in 0..4 {
        let window = http::Window::new(main.options.shared.clone(), "t".repeat(32), 47_800);
        let shared = main.options.shared.clone();
        let done = done.clone();
        thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until {
                let _ = window.state_json();
                let _ = blueteeth::mqtt::snapshot::read_state(&shared);
            }
            let _ = done.send(());
        });
    }
    for _ in 0..4 {
        assert!(
            finished.recv_timeout(Duration::from_secs(30)).is_ok(),
            "the window state hung"
        );
    }
}

#[test]
fn a_device_paired_again_replaces_its_bond_on_every_server() {
    use blueteeth::tunnel::message::BondRecord;
    const PAD: [u8; 6] = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
    let record = |key: u8| {
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&PAD);
        bytes.push(4);
        bytes.extend_from_slice(&[key; 16]);
        BondRecord::new(bytes).unwrap()
    };
    let main = Computer::new("anew-main", false);
    let desk = Computer::new("anew-desk", false);
    let (code, _) = main.shared().computers().open_code().unwrap();
    desk.shared()
        .computers()
        .join(main.listener.local_addr(), &code)
        .unwrap();
    // A node on each, without bonds yet.
    let attach = |on: &Computer, serial: &str| {
        let (tx, rx) = mpsc::channel();
        let shared = on.shared();
        shared.node_attached(serial, tx);
        shared
            .model()
            .node_found(serial, blueteeth::web::model::Link::Usb);
        shared.model().node_hello(serial, [0, 12, 0], 1, 8);
        shared.radio_hello(serial, [0, 12, 0]);
        shared.radio_message(serial, Message::BondsEnd { count: 0 });
        rx
    };
    let _main_node = attach(&main, "MAINNODE");
    let desk_node = attach(&desk, "DESKNODE");
    let held = |on: &Computer| {
        let book = on.shared().bonds();
        book.entry(&PAD).map(|e| (e.record.clone(), e.name.clone()))
    };
    let pair = |key: u8| {
        main.shared()
            .radio_message("MAINNODE", Message::BondRecord(record(key)));
    };
    let sent = |wanted: &[Message]| {
        let mut got = Vec::new();
        wait_until("the desk's node is told", || {
            got.extend(desk_node.try_iter());
            wanted.iter().all(|w| got.contains(w))
        });
    };

    pair(1);
    main.shared().bond_name(PAD, "Pro Controller");
    sent(&[Message::BondPush(record(1))]);
    wait_until("the desk has the name", || {
        held(&desk) == Some((record(1), "Pro Controller".into()))
    });

    // Paired again on the main server: the desk's node gets the new
    // bond, and drops any link made with the old one.
    pair(2);
    sent(&[
        Message::BondPush(record(2)),
        Message::DevDrop { address: PAD },
    ]);
    // A name heard since goes to the desk too, and both then agree.
    main.shared().bond_name(PAD, "Pro Controller 2");
    let new = Some((record(2), "Pro Controller 2".to_owned()));
    wait_until("both agree", || held(&main) == new && held(&desk) == new);
    thread::sleep(Duration::from_millis(2500));
    assert_eq!((held(&main), held(&desk)), (new.clone(), new));

    // Forgotten on the desk while a node of its own is away, then paired
    // again on the main server.
    desk.shared().node_detached("DESKNODE");
    desk.shared().forget_device(PAD, false);
    wait_until("forgotten on both", || held(&main).is_none());
    pair(3);
    wait_until("paired on both", || {
        held(&desk).is_some_and(|(r, _)| r == record(3))
    });
    assert!(!desk.shared().bonds().forgetting(&PAD));
    assert!(!main.shared().bonds().forgetting(&PAD));
    let back = attach(&desk, "DESKNODE");
    let told: Vec<Message> = back.try_iter().collect();
    assert!(told.contains(&Message::BondPush(record(3))));
    assert!(!told.contains(&Message::BondDelete { address: PAD }));
    main.close();
    desk.close();
}

#[test]
fn a_node_on_another_server_pairs_and_takes_devices_moving_on() {
    use blueteeth::mqtt::commands::Actions;
    use blueteeth::tunnel::message::{setting, NodeSetting};
    let main = Computer::new("reach-main", false);
    let desk = Computer::new("reach-desk", false);
    // The desk's window, which runs what other servers pass on.
    let desk_shared = desk.options.shared.clone();
    let _window = blueteeth::web::http::Window::new(desk_shared, "token".into(), 47_800);
    let (code, _) = main.shared().computers().open_code().unwrap();
    desk.shared()
        .computers()
        .join(main.listener.local_addr(), &code)
        .unwrap();
    main.settings(&json!({"roaming": {"handoff": true}}));
    let below = |value: u8| NodeSetting::byte(setting::HANDOFF_BELOW, value);
    let attach = |on: &Computer, serial: &str| {
        let (tx, rx) = mpsc::channel();
        let shared = on.shared();
        shared.node_attached(serial, tx);
        shared
            .model()
            .node_found(serial, blueteeth::web::model::Link::Usb);
        shared.model().node_hello(serial, [0, 12, 0], 1, 8);
        shared.radio_hello(serial, [0, 12, 0]);
        shared.radio_message(serial, Message::NodeSettings(vec![below(0)]));
        rx
    };
    let main_node = attach(&main, "MAINNODE");
    let desk_node = attach(&desk, "DESKNODE");

    // The main server's only node may hand a weak device off: the desk's
    // can take it.
    let handoff = below((-80i8).to_le_bytes()[0]);
    wait_until("the node may hand off", || {
        main.shared().rooms_tick(Instant::now());
        main_node
            .try_iter()
            .any(|m| matches!(m, Message::NodeSettings(list) if list.contains(&handoff)))
    });

    // "Pair a device here", from Home Assistant, on the desk's node.
    let shared: &Shared = main.shared();
    wait_until("the desk's node looks", || {
        let _ = Actions::start_scan(shared, Some("DESKNODE"));
        desk_node
            .try_iter()
            .any(|m| matches!(m, Message::ScanStart { .. }))
    });
    assert!(!main_node
        .try_iter()
        .any(|m| matches!(m, Message::ScanStart { .. })));
    main.close();
    desk.close();
}

#[test]
fn a_server_leaves_the_cluster() {
    use blueteeth::computers::cluster::SlotUse;
    let main = Computer::new("lvmain", false);
    let desk = Computer::new("lvdesk", false);
    let hub = |c: &Computer| c.shared().computers().clone();
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    let (desk_id, _) = hub(&desk).this();
    wait_until("the desk has a slot on main", || {
        hub(&main)
            .members()
            .get(&desk_id)
            .is_some_and(|m| m.slot.is_some())
    });
    let slot = usize::from(hub(&main).members()[&desk_id].slot.unwrap());
    wait_until("the desk sees the cluster", || {
        let state = hub(&desk).cluster_json(Instant::now());
        state["in_cluster"] == true && state["members"].as_array().unwrap().len() == 2
    });

    hub(&desk).leave();
    wait_until("main drops the desk", || {
        !hub(&main).is_joined(&desk_id)
            && main.keys.computer_key(&desk_id).unwrap().is_none()
            && matches!(hub(&main).slot_uses()[slot], SlotUse::Disabled { .. })
    });
    assert!(!hub(&desk).is_joined(&hub(&main).this().0));
    wait_until("the desk alone, on a slot of its own", || {
        let state = hub(&desk).cluster_json(Instant::now());
        state["in_cluster"] == false
            && hub(&desk)
                .members()
                .get(&desk_id)
                .is_some_and(|m| m.slot.is_some())
    });
    // It can join again.
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    wait_until("the desk back in main's cluster", || {
        hub(&main)
            .members()
            .get(&desk_id)
            .is_some_and(|m| !m.removed)
    });
    main.close();
    desk.close();
}

/// A keyboard on the same node moves itself and the pad from main to the
/// desk with two keys, isn't sent on while they're still held there, and
/// brings both back with the next press. Set up on the desk, by
/// listening to the keyboard on main.
/// One computer borrows the pad of the other for a test: the other keeps
/// its virtual device and player number until it's back, whether the
/// pad's node is its own or not.
fn borrowed_for_a_test_and_back(main: &Computer, desk: &Computer, pad: &DevConnected) {
    let text = address(&pad.address);
    let plays = |c: &Computer| c.device(&pad.address).and_then(|d| d.busid);
    let there_and_back = |lender: &Computer, borrower: &Computer| {
        wait_until("the pad on the lender", || plays(lender).is_some());
        let before = (plays(lender), lender.shared().player_slot(&text));
        assert_eq!(before.1, Some(1));
        wait_until("borrowed", || {
            borrower.shared().borrow_device(&text).is_ok()
        });
        wait_until("the pad on the borrower", || plays(borrower).is_some());
        wait_until("kept by the lender", || {
            lock_grace(&lender.options.grace).len() == 1
        });
        assert_eq!(lender.shared().player_slot(&text), before.1, "held");
        borrower.shared().give_back(&text).unwrap();
        wait_until("the pad back", || plays(lender).is_some());
        let after = (plays(lender), lender.shared().player_slot(&text));
        assert_eq!(after, before, "the same virtual device and number");
        wait_until("gone from the borrower", || plays(borrower).is_none());
        assert!(borrower.shared().config().lent.is_empty());
        assert!(lock_grace(&borrower.options.grace).is_empty());
    };
    there_and_back(main, desk);
    let desk_id = desk.shared().computers().own_id();
    patch_device(&main.options, pad, &json!({"computer": desk_id}));
    there_and_back(desk, main);
    patch_device(&main.options, pad, &json!({"computer": "this"}));
    wait_until("the pad on main again", || plays(main).is_some());
}

/// Headphones, the rest as `pad` has it.
fn headphones_like(pad: &DevConnected) -> DevConnected {
    #[rustfmt::skip]
    const DESCRIPTOR: [u8; 41] = [
        0x06, 0xBA, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0xC0,
        0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x06,
        0x09, 0xCD, 0x09, 0xB5, 0x09, 0xB6, 0x09, 0xB7, 0x09, 0xE9, 0x09, 0xEA, 0x81, 0x02,
        0x95, 0x02, 0x81, 0x03, 0xC0,
    ];
    DevConnected {
        dev: 2,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA3],
        id_source: IdSource::Unknown,
        vendor_id: 0,
        product_id: 0,
        name: "Headphones".into(),
        descriptor: DESCRIPTOR.to_vec(),
        ..pad.clone()
    }
}

/// Headphones on the same node play on main, then on the desk: the node says
/// only once what they take.
fn headphones_there_and_back(
    main: &Computer,
    desk: &Computer,
    node: &FakeNode,
    pad: &DevConnected,
) {
    let headphones = headphones_like(pad);
    let sounds_on = |computer: &Computer| {
        let there = computer.device(&headphones.address);
        there.is_some_and(|d| d.busid.is_some() && d.sound.is_some_and(|(f, _)| f.rate == 48_000))
    };
    patch_device(&main.options, &headphones, &json!({"computer": "this"}));
    node.give(Message::DevConnected(headphones.clone()));
    node.give(Message::AudioFormat(AudioFormat {
        dev: 2,
        codec: 0,
        rate: 48_000,
        channels: 3,
        blocks: 16,
        subbands: 8,
        allocation: 0,
        bitpool_min: 2,
        bitpool_max: 53,
        max_payload: 679,
        volume: Some(60),
    }));
    wait_until("the headphones on main", || sounds_on(main));
    let desk_id = desk.shared().computers().own_id();
    patch_device(&main.options, &headphones, &json!({"computer": desk_id}));
    wait_until("the headphones on the desk", || sounds_on(desk));
    wait_until("the desk knows they play sound", || {
        let text = address(&headphones.address);
        desk.shared().config().device(&text).sound == "normal"
    });
    patch_device(&main.options, &headphones, &json!({"computer": "this"}));
    wait_until("the headphones back on main", || sounds_on(main));
    node.give(Message::DevDisconnected {
        dev: 2,
        reason: 0x13,
    });
}

fn quick_switch_there_and_back(
    main: &Computer,
    desk: &Computer,
    node: &FakeNode,
    pad: &DevConnected,
) {
    /// A boot keyboard: modifiers, a reserved byte, six keys.
    #[rustfmt::skip]
    const DESCRIPTOR: [u8; 41] = [
        0x05, 0x01, 0x09, 0x06, 0xA1, 0x01,
        0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08,
        0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01,
        0x95, 0x06, 0x75, 0x08, 0x25, 0x65, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00, 0xC0,
    ];
    let keyboard = DevConnected {
        dev: 1,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA2],
        id_source: IdSource::Unknown,
        vendor_id: 0,
        product_id: 0,
        name: "Keyboard".into(),
        descriptor: DESCRIPTOR.to_vec(),
        ..pad.clone()
    };
    let press = |modifiers: u8, key: u8| {
        let report = vec![modifiers, 0, key, 0, 0, 0, 0, 0];
        node.give(Message::InputReport { dev: 1, report });
    };
    let both_on = |computer: &Computer| {
        [&keyboard, pad].iter().all(|d| {
            let there = computer.device(&d.address);
            there.is_some_and(|d| d.connected && d.busid.is_some())
        })
    };
    node.give(Message::DevConnected(keyboard.clone()));
    wait_until("the keyboard on main", || both_on(main));

    // The keys, as the window hears them (here, straight on main).
    let text = address(&keyboard.address);
    main.shared().quick_listen(&text, true);
    thread::sleep(Duration::from_millis(500)); // the node's thread takes it up
    press(0x01, 0);
    press(0x01, 0x1E);
    press(0, 0);
    wait_until("the keys heard", || {
        main.shared().quick_listen(&text, false)["listening"] == false
    });
    let keys = main.shared().quick_listen(&text, false)["pressed"].clone();
    assert_eq!(keys, json!(["key:1E", "key:E0"]));

    desk.shared()
        .add_quick_switch(&json!({
            "name": "Both", "devices": [text.clone(), address(&pad.address)],
            "device": text, "buttons": keys,
        }))
        .unwrap();
    wait_until("the quick switch on main", || {
        main.shared()
            .quick_wanted(&text, &Traits::of_announced(&keyboard))
            .is_some_and(|w| !w.is_empty())
    });
    thread::sleep(Duration::from_millis(500));

    press(0x01, 0x1E);
    wait_until("both on the desk", || both_on(desk));
    // Still held on arrival: they stay. Let go and pressed again: back.
    for _ in 0..5 {
        press(0x01, 0x1E);
        thread::sleep(Duration::from_millis(100));
    }
    assert!(both_on(desk), "a held combination doesn't bounce them on");
    press(0, 0);
    press(0x01, 0x1E);
    wait_until("both back on main", || both_on(main));
    press(0, 0);

    let ids: Vec<String> = main
        .shared()
        .config()
        .quick_switches
        .keys()
        .cloned()
        .collect();
    for id in ids {
        main.shared().remove_quick_switch(&id).unwrap();
    }
    wait_until("the quick switch gone from the desk", || {
        desk.shared().config().quick_switches.is_empty()
    });
    node.give(Message::DevDisconnected {
        dev: 1,
        reason: 0x13,
    });
}

#[test]
fn two_computers_join_route_play_and_move_a_device() {
    let main = Computer::new("main", true);
    let desk = Computer::new("desk", false);

    // Join: main shows a code ("Add a server"), the desk types it
    // ("Join a cluster").
    let (code, _) = main.shared().computers().open_code().unwrap();
    let (joined_id, joined_name) = desk
        .shared()
        .computers()
        .join(main.listener.local_addr(), &code)
        .unwrap();
    let (main_id, main_name) = main.shared().computers().this();
    assert_eq!((joined_id, joined_name), (main_id.clone(), main_name));
    let (desk_id, _) = desk.shared().computers().this();
    wait_until("main links back to the desk", || {
        main.shared().computers().is_joined(&desk_id)
    });
    assert!(desk.shared().computers().is_used_by(&main_id));
    assert!(main.keys.computer_key(&desk_id).unwrap().is_some());
    assert!(
        main.keys.key(&desk_id).unwrap().is_some(),
        "clusters: the desk can link to main too"
    );
    assert!(main.shared().computers().is_used_by(&desk_id));
    assert!(desk.keys.computer_key(&main_id).unwrap().is_some());
    assert!(
        desk.keys.key(&main_id).unwrap().is_some(),
        "main is a node to the desk"
    );
    wait_until("main's link to the desk", || {
        desk.shared()
            .model()
            .node_link(&main_id)
            .is_some_and(|(link, firmware)| link == Link::Computer && firmware.is_some())
    });

    // Clusters: the desk links back to main, as a node to it.
    wait_until("the desk's link back to main", || {
        main.shared()
            .model()
            .node_link(&desk_id)
            .is_some_and(|(link, firmware)| link == Link::Computer && firmware.is_some())
    });

    // Clusters: settings changed on either computer reach the other.
    main.shared()
        .config()
        .patch_settings(&json!({"controllers": {"rumble": 37}}))
        .unwrap();
    wait_until("main's setting on the desk", || {
        desk.shared().config().settings.controllers.rumble == 37
    });
    desk.shared()
        .config()
        .patch_settings(&json!({"players": {"on_leave": "close"}}))
        .unwrap();
    wait_until("the desk's setting on main", || {
        main.shared().config().settings.players.on_leave == "close"
    });
    assert_eq!(
        desk.shared().config().settings.controllers.rumble,
        37,
        "main's change kept"
    );
    // A pairing made on main reaches the desk, and a forget comes back.
    let pad = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    let mut bytes = vec![1, 0];
    bytes.extend_from_slice(&pad);
    bytes.push(4);
    bytes.extend_from_slice(&[7; 16]);
    let record = blueteeth::tunnel::message::BondRecord::new(bytes).unwrap();
    let _ = main.shared().bonds().import(record, "Pad");
    wait_until("main's pairing on the desk", || {
        desk.shared()
            .bonds()
            .entry(&pad)
            .is_some_and(|e| e.name == "Pad")
    });
    let _ = desk.shared().forget_device(pad, false);
    wait_until("the desk's forget on main", || {
        main.shared().bonds().entry(&pad).is_none()
    });

    // The DS4 plays on the desk; a node brings it to main.
    let dev = ds4();
    patch_device(&main.options, &dev, &json!({"computer": desk_id}));
    let node_key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(main.listener.local_addr(), &node_key);
    wait_until("the node's tunnel on main", || {
        main.shared()
            .model()
            .node_link(NODE_SERIAL)
            .is_some_and(|(_, f)| f.is_some())
    });
    node.give(Message::DevConnected(dev.clone()));
    wait_until("the DS4 presented on the desk", || {
        desk.device(&dev.address).is_some_and(|d| {
            d.connected && d.busid.is_some() && d.node.as_deref() == Some(main_id.as_str())
        })
    });
    let on_main = main.device(&dev.address).unwrap();
    assert!(on_main.connected);
    assert_eq!(on_main.plays_on.as_deref(), Some(desk_id.as_str()));
    assert_eq!(on_main.busid, None, "not presented on main");
    assert_eq!(
        main.shared()
            .player_slot(&blueteeth::web::model::address_text(&dev.address)),
        None,
        "not a player here"
    );

    // The desk's outputs (its player light) reach the real node, as dev 0.
    wait_until("the desk's output at the node", || node.output_for(0));

    // Input reports reach the desk.
    for _ in 0..30 {
        let mut report = vec![0x01; 64];
        report[0] = 0x01;
        node.give(Message::InputReport { dev: 0, report });
        thread::sleep(Duration::from_millis(50));
    }
    wait_until("reports counted on the desk", || {
        desk.device(&dev.address)
            .is_some_and(|d| d.reports.per_s(Instant::now()) > 0.0)
    });

    headphones_there_and_back(&main, &desk, &node, &dev);

    // Its controls are read on the desk, and asked for on main (Test).
    let window = |c: &Computer| http::Window::new(c.options.shared.clone(), "t".repeat(32), 47_800);
    let (main_window, _desk_window) = (window(&main), window(&desk));
    let live = http::Incoming {
        method: "GET".into(),
        url: format!("/api/v1/devices/{}/diagnose", address(&dev.address)),
        headers: vec![
            ("Host".into(), "127.0.0.1:47800".into()),
            (http::TOKEN_HEADER.into(), "t".repeat(32)),
        ],
        body: Vec::new(),
        body_too_large: false,
        passed_on: false,
    };
    let read = || match main_window.handle(&live) {
        http::Reply::Answer(a) => {
            serde_json::from_slice::<serde_json::Value>(&a.body).unwrap_or_default()
        }
        http::Reply::Events => serde_json::Value::Null,
    };
    assert!(
        desk.shared()
            .diagnose(&address(&dev.address))
            .is_ok_and(|d| d["controls"].is_object()),
        "read on the desk"
    );
    wait_until("its controls on main", || {
        let live = read();
        live["controls"].is_object() && live["plays_on"] == desk_id.as_str()
    });
    assert_eq!(read()["node"], NODE_SERIAL, "connected as main knows it");
    wait_until("the desk knows which node it's on", || {
        let state = desk.shared().state_now();
        let devices = state["devices"].as_array().cloned().unwrap_or_default();
        devices.iter().any(|d| {
            d["address"] == address(&dev.address).as_str() && d["via"]["node"] == NODE_SERIAL
        })
    });

    // Main shows what only the desk knows, and has it identified there.
    let on_main = || {
        let state = main.shared().state_now();
        let devices = state["devices"].as_array().cloned().unwrap_or_default();
        let pad = address(&dev.address);
        devices.into_iter().find(|d| d["address"] == pad.as_str())
    };
    wait_until("the desk's player number on main", || {
        on_main().is_some_and(|d| d["player_slot"] == 1 && d["identify"] == true)
    });
    let identify = http::Incoming {
        method: "POST".into(),
        url: format!("/api/v1/devices/{}/identify", address(&dev.address)),
        headers: live.headers.clone(),
        body: Vec::new(),
        body_too_large: false,
        passed_on: false,
    };
    let http::Reply::Answer(answer) = main_window.handle(&identify) else {
        panic!("no answer");
    };
    let said = String::from_utf8_lossy(&answer.body).into_owned();
    assert_eq!(answer.status, 202, "{said}");

    // Plays here now: unplugged on the desk, presented on main.
    patch_device(&main.options, &dev, &json!({"computer": "this"}));
    wait_until("the DS4 back on main", || {
        main.device(&dev.address)
            .is_some_and(|d| d.busid.is_some() && d.plays_on.is_none())
    });
    wait_until("the DS4 gone from the desk", || {
        desk.device(&dev.address).is_some_and(|d| !d.connected)
    });

    quick_switch_there_and_back(&main, &desk, &node, &dev);
    borrowed_for_a_test_and_back(&main, &desk, &dev);

    // And back, through the default.
    patch_device(&main.options, &dev, &json!({"computer": "default"}));
    main.settings(&json!({"computers": {"default": desk_id}}));
    wait_until("the DS4 on the desk again", || {
        desk.device(&dev.address)
            .is_some_and(|d| d.connected && d.busid.is_some())
    });

    // The node's Bluetooth goes off: both leave, also the one after the one
    // that plays elsewhere.
    let here = super::pad(1, 0x09CC, "Second pad");
    patch_device(&main.options, &here, &json!({"computer": "this"}));
    node.give(Message::DevConnected(here.clone()));
    wait_until("the second pad on main", || {
        main.device(&here.address)
            .is_some_and(|d| d.connected && d.busid.is_some())
    });
    node.give(Message::BluetoothState { enabled: false });
    for gone in [&dev, &here] {
        wait_until("its disconnect on main", || {
            main.device(&gone.address).is_some_and(|d| !d.connected)
        });
    }
    node.give(Message::BluetoothState { enabled: true });
    node.give(Message::DevConnected(dev.clone()));
    wait_until("the DS4 back on the desk", || {
        desk.device(&dev.address)
            .is_some_and(|d| d.connected && d.busid.is_some())
    });

    // The desk goes away (it removes main): main falls back to playing it.
    main.settings(&json!({"roaming": {"grace_s": 0}}));
    assert!(desk.shared().remove_computer(&main_id).is_ok());
    assert!(
        desk.keys.key(&main_id).unwrap().is_none(),
        "the key is deleted"
    );
    wait_until("main refused by the desk", || {
        main.shared()
            .computers()
            .json(&|_| false, 0, Instant::now())["joined"][0]["state"]
            == "refused"
    });
    wait_until("the DS4 falls back to main", || {
        main.device(&dev.address)
            .is_some_and(|d| d.busid.is_some() && d.plays_on.is_none())
    });

    // Wait instead: connected, played nowhere.
    main.settings(&json!({"computers": {"when_away": "wait"}}));
    wait_until("the DS4 waits", || {
        main.device(&dev.address)
            .is_some_and(|d| d.connected && d.waiting && d.busid.is_none())
    });

    // Main removes the desk: the DS4 follows the default, which is
    // this PC again.
    assert!(main.shared().remove_computer(&desk_id).is_ok());
    assert_eq!(main.shared().config().settings.computers.default, "this");
    assert!(main.keys.computer_key(&desk_id).unwrap().is_none());
    wait_until("the DS4 plays on main after the removal", || {
        main.device(&dev.address)
            .is_some_and(|d| d.busid.is_some() && !d.waiting)
    });

    drop(node);
    main.close();
    desk.close();
}

#[test]
fn joining_takes_the_right_code_once_and_locks_after_three_wrong() {
    let main = Computer::new("lock-main", false);
    let desk = Computer::new("lock-desk", false);
    let address = desk.listener.local_addr();
    let hub = main.shared().computers().clone();

    let error = hub
        .add(address, &JoinCode::generate().unwrap())
        .unwrap_err();
    assert!(error.contains("no join code"), "{error}");
    let (code, _) = desk.shared().computers().open_code().unwrap();
    for _ in 0..3 {
        let error = hub
            .add(address, &JoinCode::generate().unwrap())
            .unwrap_err();
        assert!(error.contains("wrong"), "{error}");
    }
    let error = hub.add(address, &code).unwrap_err();
    assert!(error.contains("locked"), "{error}");
    // Only that address is locked: someone else's wrong codes don't
    // keep the owner from joining from another computer.
    assert!(
        desk.shared().computers().open_code().is_ok(),
        "a new code can be made"
    );
    assert!(!desk.shared().computers().is_joined("x"));
    let json = desk
        .shared()
        .computers()
        .json(&|_| false, 0, Instant::now());
    assert!(json["join"]["locked_s"].is_null(), "not locked for all");
    assert!(json["used_by"].as_array().unwrap().is_empty());
    main.close();
    desk.close();
}

#[test]
fn a_computer_already_joined_cant_be_joined_again() {
    let main = Computer::new("again-main", false);
    let desk = Computer::new("again-desk", false);
    let address = desk.listener.local_addr();
    let hub = main.shared().computers().clone();
    let (code, _) = desk.shared().computers().open_code().unwrap();
    let (desk_id, _) = hub.add(address, &code).unwrap();
    let key = main.keys.computer_key(&desk_id).unwrap().unwrap();
    let (code, _) = desk.shared().computers().open_code().unwrap();
    let error = hub.add(address, &code).unwrap_err();
    assert_eq!(error, "That computer is already joined; remove it first");
    assert!(hub.is_joined(&desk_id));
    assert_eq!(
        main.keys
            .computer_key(&desk_id)
            .unwrap()
            .unwrap()
            .as_bytes(),
        key.as_bytes(),
        "its key isn't replaced"
    );
    main.close();
    desk.close();
}

#[test]
fn an_unproven_hello_with_a_real_serial_cant_keep_the_node_out() {
    let main = Computer::new("unproven", true);
    let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    // Someone without the key sends the node's hello first: it gets a
    // nonce, but can't answer the fence.
    let impostor = net::connect_as_node(
        main.listener.local_addr(),
        NODE_SERIAL,
        &NodeKey::generate().unwrap(),
    )
    .unwrap();
    thread::sleep(Duration::from_millis(100));
    let node = FakeNode::connect(main.listener.local_addr(), &key);
    wait_until("the real node's tunnel", || {
        main.shared()
            .model()
            .node_link(NODE_SERIAL)
            .is_some_and(|(_, firmware)| firmware.is_some())
    });
    drop((impostor, node));
    main.close();
}

#[test]
fn an_unproven_hello_with_a_servers_id_changes_nothing_about_that_server() {
    const DESK: &str = "RC00112233445566";
    // A PC that joined this one before clusters: its key is held, but
    // not its address, which its first call gives.
    let dir = Computer::dir("unproven-server");
    let _ = std::fs::remove_dir_all(&dir);
    let key = NodeKey::generate().unwrap();
    KeyStore::new(dir.clone()).set_key(DESK, &key).unwrap();
    std::fs::write(
        dir.join("computers.json"),
        json!({"id": "RC0011223344556F", "joined": [],
               "used_by": [{"id": DESK, "name": "DESK"}]})
        .to_string(),
    )
    .unwrap();
    let main = Computer::on(dir, false);
    assert!(main.shared().computers().is_used_by(DESK));
    let called = || {
        let json = main
            .shared()
            .computers()
            .json(&|_| false, 0, Instant::now());
        !json["joined"].as_array().unwrap().is_empty()
    };
    let to = main.listener.local_addr();
    let impostor = net::connect_as_node(to, DESK, &NodeKey::generate().unwrap()).unwrap();
    thread::sleep(Duration::from_millis(500));
    assert!(!called(), "it would call whoever sent the hello");
    drop(impostor);
    // The PC itself is still linked back to.
    let desk = FakeNode::connect_as(to, DESK, &key);
    wait_until("the way back to the real one", called);
    drop(desk);
    main.close();
}

#[test]
fn a_keyboard_a_node_announces_waits_unless_it_was_paired_from_a_window() {
    let main = Computer::new("announced", true);
    main.shared().approve_known();
    let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(main.listener.local_addr(), &key);
    wait_until("the node", || {
        let model = main.shared().model();
        let link = model.node_link(NODE_SERIAL);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    });
    let keyboard = |dev: u8| DevConnected {
        id_source: IdSource::Unknown,
        descriptor: vec![0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0],
        ..pad(dev, 0x09CC, "Keyboard")
    };
    let plays = |dev: &DevConnected| {
        let device = main.device(&dev.address);
        device.is_some_and(|d| d.connected && d.busid.is_some())
    };
    let asks = || main.shared().pairing_json()["asks"].clone();

    // Its node says it paired it and that it's connected: held.
    let own = keyboard(1);
    node.give(Message::PairResult {
        address: own.address,
        status: 0,
    });
    node.give(Message::DevConnected(own.clone()));
    wait_until("the question", || asks()[0]["held"] == true);
    assert!(!plays(&own));
    main.shared().start_pair(own.address, None).unwrap();
    wait_until("the allowed keyboard", || plays(&own));

    // A controller needs no yes, unless it's to be passed through as it is.
    let controller = pad(2, 0x09CC, "Pad");
    node.give(Message::DevConnected(controller.clone()));
    wait_until("the controller", || plays(&controller));

    // Paired from the window: plays at once.
    let paired = keyboard(3);
    main.shared().start_scan(None, None).unwrap();
    node.give(Message::ScanResult(
        blueteeth::tunnel::message::ScanResult {
            transport: Transport::Classic,
            address_type: 0,
            address: paired.address,
            rssi: -50,
            class_of_device: 0,
            appearance: 0,
            flags: 2,
            name: "Keyboard".into(),
        },
    ));
    wait_until("the keyboard found", || {
        main.shared().start_pair(paired.address, None).is_ok()
    });
    node.give(Message::PairResult {
        address: paired.address,
        status: 0,
    });
    node.give(Message::DevConnected(paired.clone()));
    wait_until("the paired keyboard", || plays(&paired));
    assert_eq!(asks(), json!([]));
    // Gone while it's held: no question left.
    node.give(Message::DevConnected(keyboard(4)));
    wait_until("the next question", || asks()[0]["held"] == true);
    node.give(Message::DevDisconnected { dev: 4, reason: 8 });
    wait_until("no question", || asks() == json!([]));
    drop(node);
    main.close();
}

#[test]
fn a_joycon_2_paired_from_the_window_stores_its_node_once() {
    let main = Computer::new("gen2-host", true);
    let key = main.keys.key_or_new(NODE_SERIAL).unwrap();
    let node = FakeNode::connect(main.listener.local_addr(), &key);
    wait_until("the node", || {
        let model = main.shared().model();
        let link = model.node_link(NODE_SERIAL);
        link.is_some_and(|(_, firmware)| firmware.is_some())
    });
    let host = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    node.give(Message::Identity(
        blueteeth::tunnel::message::NodeIdentity {
            active: host,
            factory: host,
            flags: 2,
            bonds: 0,
        },
    ));
    let joycon = DevConnected {
        transport: Transport::Le,
        ..pad(1, 0x2066, "Joy-Con 2 (R)")
    };
    main.shared().start_scan(None, None).unwrap();
    node.give(Message::ScanResult(
        blueteeth::tunnel::message::ScanResult {
            transport: Transport::Le,
            address_type: 0,
            address: joycon.address,
            rssi: -50,
            class_of_device: 0,
            appearance: 0,
            flags: 2,
            name: joycon.name.clone(),
        },
    ));
    wait_until("the Joy-Con found", || {
        main.shared().start_pair(joycon.address, None).is_ok()
    });
    node.give(Message::DevConnected(joycon.clone()));
    node.give(Message::PairResult {
        address: joycon.address,
        status: 0,
    });
    // It goes half way: carried on when it's back.
    wait_until("the first step", || node.output_for(1));
    node.give(Message::DevDisconnected { dev: 1, reason: 8 });
    wait_until("the window to say so", || {
        main.shared().pairing_json()["pair"]["left_early"] == true
    });
    node.give(Message::DevConnected(joycon.clone()));
    // The controller answers every command; the pairing ones are kept.
    let steps = std::cell::RefCell::new(Vec::new());
    let answer = || {
        for message in node.got.try_iter() {
            let Message::OutputReport { dev: 1, report, .. } = message else {
                continue;
            };
            if report[0] != 0x02 {
                continue;
            }
            let (command, sub) = (report[1], report[4]);
            if command == 0x15 {
                steps.borrow_mut().push((sub, report[9..].to_vec()));
            }
            let mut reply = vec![0x06, command, 0x01, 0x01, sub, 0x10, 0x78, 0, 0, 0x01];
            reply.extend_from_slice(&[0; 16]);
            node.give(Message::InputReport {
                dev: 1,
                report: reply,
            });
        }
    };
    wait_until("the node stored in the controller", || {
        answer();
        main.shared().pairing_json()["pair"]["remembers"] == true
    });
    let presented = || {
        answer();
        let device = main.device(&joycon.address);
        device.is_some_and(|d| d.connected && d.busid.is_some())
    };
    wait_until("the Joy-Con presented", presented);
    let mut done = std::mem::take(&mut *steps.borrow_mut());
    done.dedup(); // a step asked again before its answer came
    let subs: Vec<u8> = done.iter().map(|(sub, _)| *sub).collect();
    assert_eq!(subs, [0x01, 0x04, 0x02, 0x03]);
    assert_eq!(done[0].1[2..8], [0x55, 0x44, 0x33, 0x22, 0x11, 0x02]);

    // Back by itself: nothing is stored again.
    node.give(Message::DevDisconnected { dev: 1, reason: 8 });
    node.give(Message::DevConnected(joycon.clone()));
    let until = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < until {
        answer();
        thread::sleep(Duration::from_millis(20));
    }
    assert!(steps.borrow().is_empty());
    drop(node);
    main.close();
}

#[test]
fn joycon_2s_paired_on_two_servers_leave_no_old_pairing_on_the_page() {
    let main = Computer::new("pairs-main", true);
    let desk = Computer::new("pairs-desk", true);
    let (code, _) = desk.shared().computers().open_code().unwrap();
    main.shared()
        .computers()
        .add(desk.listener.local_addr(), &code)
        .unwrap();
    let window = http::Window::new(main.options.shared.clone(), "t".repeat(32), 47_800);
    // Answers what main passes on.
    let _desk_window = http::Window::new(desk.options.shared.clone(), "t".repeat(32), 47_800);
    let shown = || window.state_json()["pairing"]["pair"].clone();
    // A node on each, which pairs what it's told to, and answers.
    let serials = [NODE_SERIAL, "E6614C311B5C5C22"];
    let nodes: Vec<FakeNode> = [&main, &desk]
        .into_iter()
        .zip(serials)
        .map(|(computer, serial)| {
            let key = computer.keys.key_or_new(serial).unwrap();
            let node = FakeNode::connect_as(computer.listener.local_addr(), serial, &key);
            wait_until("the node", || {
                let link = computer.shared().model().node_link(serial);
                link.is_some_and(|(_, firmware)| firmware.is_some())
            });
            node.give(Message::Identity(
                blueteeth::tunnel::message::NodeIdentity {
                    active: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
                    factory: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
                    flags: 2,
                    bonds: 0,
                },
            ));
            node
        })
        .collect();
    let play = |joycons: &[DevConnected]| {
        for (node, joycon) in nodes.iter().zip(joycons) {
            for message in node.got.try_iter() {
                match message {
                    Message::Pair { address, .. } => {
                        node.give(Message::DevConnected(joycon.clone()));
                        node.give(Message::PairResult { address, status: 0 });
                    }
                    Message::OutputReport { dev, report, .. } if report[0] == 0x02 => {
                        let mut reply = vec![0x06, report[1], 1, 1, report[4], 0x10, 0x78, 0, 0, 1];
                        reply.extend_from_slice(&[0; 16]);
                        node.give(Message::InputReport { dev, report: reply });
                    }
                    _ => {}
                }
            }
        }
    };
    let joycons = [
        DevConnected {
            transport: Transport::Le,
            ..pad(1, 0x2066, "Joy-Con 2 (R)")
        },
        DevConnected {
            transport: Transport::Le,
            ..pad(2, 0x2067, "Joy-Con 2 (L)")
        },
    ];
    // What a running service does about once a second.
    let tick = || {
        for computer in [&main, &desk] {
            computer.shared().pairing_tick(Instant::now());
        }
    };
    wait_until("both nodes on main's page", || {
        tick();
        play(&joycons);
        let state = window.state_json();
        let list = state["nodes"].as_array().cloned().unwrap_or_default();
        serials.iter().all(|serial| {
            list.iter()
                .any(|n| n["serial"] == *serial && n["pairing"] == true)
        })
    });
    main.shared().scan_everywhere(None, None).unwrap();
    for ((node, joycon), serial) in nodes.iter().zip(&joycons).zip(serials) {
        node.give(Message::ScanResult(
            blueteeth::tunnel::message::ScanResult {
                transport: Transport::Le,
                address_type: 0,
                address: joycon.address,
                rssi: -50,
                class_of_device: 0,
                appearance: 0,
                flags: 2,
                name: joycon.name.clone(),
            },
        ));
        wait_until("the pairing started", || {
            play(&joycons);
            main.shared()
                .pair_everywhere(joycon.address, Some(serial))
                .is_ok()
        });
        // The first one's record doesn't stand in for the second.
        wait_until("this one saved", || {
            play(&joycons);
            let pair = shown();
            pair["address"] == address(&joycon.address).as_str() && pair["remembers"] == true
        });
    }
    // "Pair another": nothing left, here or there.
    main.shared().dismiss_pair_everywhere().unwrap();
    assert!(desk.shared().pairing_json()["pair"].is_null());
    wait_until("an empty page", || shown().is_null());
    // Forgotten on main: the desk's node is told too, though neither
    // has been heard since, and nothing is kept of it on either.
    let text = address(&joycons[1].address);
    main.shared().forget_whole(joycons[1].address, true);
    let mut told = [false; 2];
    wait_until("both nodes told to forget it", || {
        tick();
        for (node, told) in nodes.iter().zip(&mut told) {
            *told |= node.got.try_iter().any(
                |m| matches!(m, Message::BondDelete { address } if address == joycons[1].address),
            );
        }
        told == [true; 2]
    });
    wait_until("its name gone on both", || {
        tick();
        [&main, &desk]
            .iter()
            .all(|c| !c.shared().model().remembered.contains_key(&text))
    });
    drop(nodes);
    main.close();
    desk.close();
}

#[test]
fn main_going_away_keeps_its_devices_for_the_grace_period() {
    let main = Computer::new("grace-main", false);
    let desk = Computer::new("grace-desk", false);
    let (code, _) = desk.shared().computers().open_code().unwrap();
    main.shared()
        .computers()
        .add(desk.listener.local_addr(), &code)
        .unwrap();
    let (main_id, _) = main.shared().computers().this();
    // The desk may hear of it a moment after `add` returns.
    wait_until("the desk to know main", || {
        desk.shared().is_computer_link(&main_id)
    });

    // On the desk, main is a node: its link ends with a device on it.
    let (server, options) = (Server::new(), &desk.options);
    let (outputs, _sent) = mpsc::channel();
    let mut presenting = Presenting::default();
    let dev = ds4();
    connect_on(&mut presenting, &server, options, &main_id, &dev, &outputs);
    presenting.release_all(&server, options, &main_id, false);
    assert!(presenting.devices.is_empty());
    assert_eq!(
        lock_grace(&options.grace).len(),
        1,
        "kept, to be taken back"
    );

    // So are a Wi-Fi node's when its link is lost.
    let mut presenting = Presenting::default();
    let xbox = pad(4, 0x09CC, "Wireless Controller");
    connect(&mut presenting, &server, options, &xbox, &outputs);
    presenting.release_all(&server, options, NODE, true);
    assert_eq!(lock_grace(&options.grace).len(), 2, "kept, to be resumed");

    // A real node's devices still go at once when it's gone.
    let mut presenting = Presenting::default();
    let other = pad(3, 0x09CC, "Wireless Controller");
    connect(&mut presenting, &server, options, &other, &outputs);
    presenting.release_all(&server, options, NODE, false);
    assert_eq!(lock_grace(&options.grace).len(), 2, "not kept");
    main.close();
    desk.close();
}

/// Headphones that were switched on: the nodes listen for them, and the one
/// that hears them best calls them.
#[test]
fn headphones_are_called_when_they_are_switched_on() {
    const DEN: &str = "E6614C311B7A8B2E";
    let main = Computer::new("switched-on", true);
    let shared = main.shared();
    let [here, den] = [NODE_SERIAL, DEN].map(|serial| {
        let key = main.keys.key_or_new(serial).unwrap();
        FakeNode::connect_as(main.listener.local_addr(), serial, &key)
    });
    wait_until("the nodes", || {
        let model = shared.model();
        let ready = model.nodes.iter().filter(|n| n.firmware.is_some());
        ready.count() == 2
    });
    for n in &mut shared.model().nodes {
        n.firmware = Some([0, 29, 0]);
    }
    let headphones = headphones_like(&super::pad(2, 0x09CC, "Pad"));
    let (address, text) = (headphones.address, self::address(&headphones.address));
    shared.plays_sound(&address);
    shared.model().remember_name(&text, "WH-1000XM5");
    for node in [&here, &den] {
        node.give(Message::NodeBoard {
            features: blueteeth::tunnel::message::NODE_BOARD_AUDIO,
            board: "pico2_w".into(),
            serial: None,
        });
    }
    let list = vec![Watched::new(address, "WH-1000XM5")];
    for node in [&here, &den] {
        wait_until("the list", || {
            shared.rooms_tick(Instant::now());
            let list = Message::AudioWatch(list.clone());
            node.got.try_iter().any(|m| m == list)
        });
    }

    let heard = |rssi| Message::AudioHeard {
        address,
        rssi,
        taken: false,
    };
    here.give(heard(-75));
    den.give(heard(-50));
    wait_until("the call", || {
        here.give(heard(-75));
        den.give(heard(-50));
        shared.rooms_tick(Instant::now());
        let call = Message::AudioCall { address };
        assert!(
            !here.got.try_iter().any(|m| m == call),
            "it hears them less"
        );
        den.got.try_iter().any(|m| m == call)
    });
    den.give(Message::DevConnected(headphones));
    wait_until("them there", || {
        let state = shared.state_now();
        let device = &state["devices"][0];
        device["node"] == DEN && device["switched_on"]["now"] == true
    });

    // Turned off on their page, the nodes are told.
    let off = json!({ "connect_when_on": false });
    shared.patch_device(&text, &off, "test").unwrap();
    wait_until("none to hear", || {
        shared.rooms_tick(Instant::now());
        den.got
            .try_iter()
            .any(|m| m == Message::AudioWatch(Vec::new()))
    });
    drop((here, den));
    main.close();
}

/// Headphones moved to another node: the one they're on lets them go, and the
/// chosen one calls them, as they don't look for a node themselves.
#[test]
fn headphones_are_called_by_the_node_chosen_for_them() {
    const DEN: &str = "E6614C311B7A8B2E";
    let main = Computer::new("called", true);
    let shared = main.shared();
    let [here, den] = [NODE_SERIAL, DEN].map(|serial| {
        let key = main.keys.key_or_new(serial).unwrap();
        FakeNode::connect_as(main.listener.local_addr(), serial, &key)
    });
    wait_until("the nodes", || {
        let model = shared.model();
        let ready = model.nodes.iter().filter(|n| n.firmware.is_some());
        ready.count() == 2
    });
    for node in [&here, &den] {
        node.give(Message::NodeBoard {
            features: blueteeth::tunnel::message::NODE_BOARD_AUDIO,
            board: "pico2_w".into(),
            serial: None,
        });
    }
    for n in &mut shared.model().nodes {
        n.firmware = Some([0, 27, 0]);
    }
    let headphones = headphones_like(&super::pad(2, 0x09CC, "Pad"));
    shared.plays_sound(&headphones.address);
    here.give(Message::DevConnected(headphones.clone()));
    let text = address(&headphones.address);
    wait_until("the headphones", || {
        let state = shared.state_now();
        let sound = |n: &serde_json::Value| n["board"]["sound"] == true;
        state["devices"][0]["connected"] == true
            && state["nodes"].as_array().unwrap().iter().all(sound)
    });

    let to_den = json!({ "node": DEN });
    assert_eq!(
        shared.connect_through(&text, &to_den).unwrap()["dropped"],
        true
    );
    let address = headphones.address;
    let called = || {
        shared.rooms_tick(Instant::now());
        let call = Message::AudioCall { address };
        den.got.try_iter().any(|m| m == call)
    };
    wait_until("they're let go", || {
        assert!(!called(), "not while they're still on the other");
        here.got
            .try_iter()
            .any(|m| m == Message::DevDrop { address })
    });
    here.give(Message::DevDisconnected { dev: 2, reason: 0 });
    wait_until("the call", called);
    den.give(Message::DevConnected(headphones));
    wait_until("them there", || {
        shared.state_now()["devices"][0]["node"] == DEN && shared.rooms().wished(&address).is_none()
    });
    drop((here, den));
    main.close();
}
