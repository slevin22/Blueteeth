use super::*;

#[test]
fn the_lowest_key_slot_not_offline_connects_to_the_broker() {
    // Slot 0 connects; slot 1 stands by while slot 0 is there.
    assert_eq!(mqtt_pick("A", Some(0), &[("B", Some(1), "Desk")]), None);
    assert_eq!(
        mqtt_pick("B", Some(1), &[("A", Some(0), "Laptop")]),
        Some("Laptop".into())
    );
    // Slot 0 offline (not listed): slot 1 takes over.
    assert_eq!(mqtt_pick("B", Some(1), &[]), None);
    // No slot yet ranks last; the same slot falls to the id.
    assert_eq!(
        mqtt_pick("C", None, &[("B", Some(3), "Den"), ("A", Some(2), "Hall")]),
        Some("Hall".into())
    );
    assert_eq!(mqtt_pick("A", None, &[("B", None, "Den")]), None);
}

#[test]
fn only_node_serials_are_listed_as_known_nodes() {
    assert!(known_serial("E6614C311B7A8E2D"));
    assert!(!known_serial(""));
    assert!(!known_serial("../settings"));
    assert!(!known_serial(&"A".repeat(33)));
}

fn key(byte: u8) -> [u8; 65] {
    [byte; 65]
}

fn info(state: u8, link: [u8; 8], signing: [u8; 8]) -> SlotInfo {
    SlotInfo {
        state,
        counter: 1,
        changed_by: 0,
        link_fingerprint: link,
        signing_fingerprint: signing,
    }
}

#[test]
fn long_requests_go_as_parts_that_join_back() {
    let long = json!({ "t": "status", "x": "y".repeat(PART * 2) });
    let parts = request(&long);
    assert_eq!(parts.len(), 3);
    let mut joined = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let Message::Cluster { more, body, .. } = part else {
            panic!()
        };
        assert_eq!(*more, i < 2);
        assert!(body.0.len() <= PART);
        assert!(part.encode().is_ok(), "fits one frame");
        joined.extend_from_slice(&body.0);
    }
    assert_eq!(serde_json::from_slice::<Value>(&joined).unwrap(), long);
    assert_eq!(request(&json!({})).len(), 1);
}

#[test]
fn slot_items_round_trip() {
    for slot in [
        SlotUse::InUse { signing: key(4) },
        SlotUse::Disabled {
            signing_fingerprint: fingerprint(&key(4)),
        },
    ] {
        let value = slot.to_value().unwrap();
        assert_eq!(SlotUse::from_value(&value), slot);
    }
    let uses = slot_uses(&[
        (
            "1".into(),
            SlotUse::InUse { signing: key(1) }.to_value().unwrap(),
        ),
        ("9".into(), json!({})),
    ]);
    assert_eq!(uses[1], SlotUse::InUse { signing: key(1) });
    assert_eq!(free_slot(&uses, None), Some(0));
    assert_eq!(free_slot(&uses, Some(0)), Some(2));
    // None empty: a disabled one is filled again, one in use never.
    let mut full: [SlotUse; SLOT_COUNT] = std::array::from_fn(|n| SlotUse::InUse {
        signing: key(n as u8),
    });
    assert_eq!(free_slot(&full, None), None);
    for n in [3, 5] {
        full[n] = SlotUse::Disabled {
            signing_fingerprint: [0; 8],
        };
    }
    assert_eq!(free_slot(&full, None), Some(3));
    assert_eq!(free_slot(&full, Some(3)), Some(5));
}

#[test]
fn nodes_are_filled_first_then_disabled() {
    let mut cluster: [SlotUse; SLOT_COUNT] = std::array::from_fn(|_| SlotUse::Empty);
    cluster[0] = SlotUse::Disabled {
        signing_fingerprint: fingerprint(&key(1)),
    };
    cluster[1] = SlotUse::InUse { signing: key(2) };
    cluster[2] = SlotUse::InUse { signing: key(3) };
    let mut node = [SlotInfo::EMPTY; SLOT_COUNT];
    node[0] = info(1, [1; 8], fingerprint(&key(1)));
    node[2] = info(1, [3; 8], fingerprint(&key(3)));
    // A slot the cluster doesn't know is left alone.
    node[5] = info(1, [5; 8], [5; 8]);
    let actions = reconcile(&node, &cluster);
    assert_eq!(
        actions,
        vec![
            NodeAction::Fill {
                slot: 1,
                node: SlotInfo::EMPTY
            },
            NodeAction::Disable(0)
        ]
    );
}

#[test]
fn fills_reuse_the_key_unless_the_slot_was_disabled_with_it() {
    let signing = key(7);
    let stored = NodeKey::from_bytes([9; 32]);
    let stored_fp = fingerprint(stored.as_bytes());
    // Has it all: nothing.
    let full = info(1, stored_fp, fingerprint(&signing));
    assert!(fill_keys(Some(stored.clone()), &full, &signing)
        .unwrap()
        .is_none());
    // Empty: the stored key.
    let (k, new) = fill_keys(Some(stored.clone()), &SlotInfo::EMPTY, &signing)
        .unwrap()
        .unwrap();
    assert_eq!((k.as_bytes(), new), (stored.as_bytes(), false));
    // Disabled with the stored key: a new one.
    let disabled = info(2, stored_fp, [0; 8]);
    let (k, new) = fill_keys(Some(stored.clone()), &disabled, &signing)
        .unwrap()
        .unwrap();
    assert!(new && k.as_bytes() != stored.as_bytes());
    // None stored: a new one.
    assert!(
        fill_keys(None, &SlotInfo::EMPTY, &signing)
            .unwrap()
            .unwrap()
            .1
    );
}

#[test]
fn members_order_claims_by_since_then_id() {
    let a = Member::from_value("RC000000000000AA", &json!({"since": 0, "slot": 0}));
    let b = Member::from_value("RC000000000000BB", &json!({"since": 5, "slot": 0}));
    assert!(a.earlier_than(&b) && !b.earlier_than(&a));
    let round = Member::from_value(&a.id, &a.to_value());
    assert_eq!(round, a);
    assert_eq!(a.slot, Some(0));
}

const NEW: &str = "RC00000000000001";
const OTHER: &str = "RC00000000000002";
const FOR: &str = "RC00000000000003";

struct NoStore;

impl super::super::sharing::SettingsIo for NoStore {
    fn read(&self) -> crate::settings::Config {
        crate::settings::Config::default()
    }
    fn write(&self, _: &crate::settings::Config, _: crate::settings::Config) -> bool {
        true
    }
}

/// A hub in a cluster with [`NEW`], [`OTHER`] and [`FOR`], no links.
fn member_hub() -> Arc<Computers> {
    let hub = Arc::new(Computers::default());
    hub.sharing
        .start("RC000000000000AA", None, Box::new(NoStore), None);
    for id in [NEW, OTHER, FOR] {
        hub.admit(id, id);
    }
    hub
}

/// One server of the hub's cluster: it alone keeps the shared slot, as
/// none is linked.
fn hub_with_keys(name: &str) -> (Arc<Computers>, KeyStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!("blueteeth-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let hub = member_hub();
    hub.inner().id = "RC000000000000AA".into();
    hub.admit("RC000000000000AA", "ME");
    (hub, KeyStore::new(dir.clone()), dir)
}

#[test]
fn a_server_reaches_a_node_it_never_held() {
    const NODE: &str = "2307530000006681";
    let (hub, keys, dir) = hub_with_keys("shared-slot");
    hub.keep_shared_slot(&keys, &hub.members());
    let slot = hub.shared_slot().unwrap();
    assert_eq!(
        slot.known_to,
        hub.members().into_keys().collect(),
        "every member has it"
    );
    let uses = hub.slot_uses();
    assert!(
        uses[7]
            == SlotUse::InUse {
                signing: slot.signing
            }
    );
    // Linked to another server once: known, and with no key file here.
    assert!(
        keys.link_keys(NODE).unwrap().is_empty(),
        "nor for strangers"
    );
    hub.publish(&format!("{KNOWN_NODES}{NODE}"), Some(json!({"since": 1})));
    hub.keep_shared_slot(&keys, &hub.members());
    let found = keys.link_keys(NODE).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].slot, found[0].current), (7, false));
    assert!(found[0].key == shared_slot::node_key(&slot.secrets[0], NODE));
    // It hears this server's beacons.
    assert_eq!(crate::discovery::store_beacon_keys(&keys).len(), 1);

    // Nothing to do again, until a member goes.
    hub.keep_shared_slot(&keys, &hub.members());
    assert!(hub.shared_slot().unwrap() == slot);
    hub.remove_member(OTHER, false);
    hub.keep_shared_slot(&keys, &hub.members());
    let after = hub.shared_slot().unwrap();
    assert!(after.secrets[0] != slot.secrets[0] && after.secrets[1] == slot.secrets[0]);
    assert!(!after.known_to.contains(OTHER));
    assert!(
        hub.slot_uses()[7]
            == SlotUse::InUse {
                signing: after.signing
            }
    );
    hub.keep_shared_slot(&keys, &hub.members());
    assert_eq!(keys.link_keys(NODE).unwrap().len(), 2, "new, and before");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_node_held_here_gets_the_shared_key_at_once() {
    const NODE: &str = "2307530000006681";
    let (hub, keys, dir) = hub_with_keys("shared-fill");
    hub.inner().keys = Some(Arc::new(keys.clone()));
    hub.keep_shared_slot(&keys, &hub.members());
    let slot = hub.shared_slot().unwrap();
    let filled = |slots: &[SlotInfo; SLOT_COUNT]| -> Vec<SlotKeys> {
        let sent = hub.node_slots(NODE, slots).into_iter();
        sent.filter_map(|m| match m {
            Message::SlotSet { slot: 7, keys } => Some(*keys),
            _ => None,
        })
        .collect()
    };
    let mut slots = [info(0, [0; 8], [0; 8]); SLOT_COUNT];
    let key = shared_slot::node_key(&slot.secrets[0], NODE);
    assert!(filled(&slots) == [SlotKeys::new(*key.as_bytes(), slot.signing)]);
    slots[7] = info(1, fingerprint(key.as_bytes()), fingerprint(&slot.signing));
    assert!(filled(&slots).is_empty(), "it has it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_in_the_last_slot_keeps_it() {
    let (hub, keys, dir) = hub_with_keys("shared-taken");
    let mut other = hub.members().remove(OTHER).unwrap();
    other.slot = Some(7);
    hub.publish(&format!("{MEMBERS}{OTHER}"), Some(other.to_value()));
    hub.keep_shared_slot(&keys, &hub.members());
    assert!(hub.shared_slot().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_message_cut_off_by_a_lost_link_doesnt_spoil_the_next() {
    let hub = member_hub();
    let ask = json!({"t": "code_for", "for": FOR, "x": "y".repeat(PART)});
    let parts = request(&ask);
    assert!(hub.cluster_in(NEW, true, &parts[0]).is_empty());
    hub.forget_link(NEW, true);
    let answers: Vec<Message> = parts
        .iter()
        .flat_map(|part| hub.cluster_in(NEW, true, part))
        .collect();
    assert_eq!(answers.len(), 1, "answered with a code");
}

#[test]
fn two_servers_added_at_once_each_get_their_own_introduction() {
    let hub = member_hub();
    let waiting: Vec<_> = [NEW, OTHER]
        .map(|id| {
            let (tx, rx) = mpsc::channel();
            let key = (id.to_owned(), FOR.to_owned());
            lock(&hub.cluster).codes.insert(key, tx);
            (id, rx)
        })
        .into();
    for (id, _) in &waiting {
        for part in request(&json!({"t": "code", "for": FOR, "code": id, "port": 1})) {
            hub.cluster_in(id, true, &part);
        }
    }
    for (id, rx) in &waiting {
        assert_eq!(rx.try_recv().unwrap().0, *id);
    }
}

#[test]
fn a_removed_server_let_in_again_is_a_member_before_its_link_is_kept() {
    let hub = member_hub();
    let key = format!("{MEMBERS}{NEW}");
    let mut member = hub.members().remove(NEW).unwrap();
    member.removed = true;
    hub.publish(&key, Some(member.to_value()));
    hub.admit(NEW, "Desk");
    let again = hub.members().remove(NEW).unwrap();
    assert!(!again.removed);
    assert_ne!(again.join, member.join);
}

#[test]
fn the_old_slot_stays_on_a_node_until_it_reports_the_new_keys() {
    const NODE: &str = "2307530000006681";
    let dir = std::env::temp_dir().join(format!("blueteeth-oldslot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let keys = Arc::new(KeyStore::new(dir.clone()));
    let signing_dir = dir.join("signing");
    let old_public = signing::create(&signing_dir).unwrap().public;
    let old_key = keys.key_or_new(NODE).unwrap();
    let hub = Arc::new(Computers::default());
    hub.start(Some(keys.clone()));
    hub.set_cluster_io(
        Some(signing_dir),
        Arc::new(|_, _| {}),
        Arc::new(|_| json!({})),
    );
    let own_id = hub.own_id();
    hub.sharing.start(&own_id, None, Box::new(NoStore), None);
    hub.cluster_tick();
    let mut report = [SlotInfo::EMPTY; SLOT_COUNT];
    report[0] = info(1, fingerprint(old_key.as_bytes()), fingerprint(&old_public));
    assert!(hub.node_slots(NODE, &report).is_empty(), "has it all");

    let slot = hub.rotate_own().unwrap();
    // However often the node says it hasn't the new keys, as after
    // refusing them, it gets those and keeps the old ones.
    for _ in 0..2 {
        let sent = hub.node_slots(NODE, &report);
        assert!(
            matches!(sent.as_slice(), [Message::SlotSet { slot: s, .. }] if *s == slot),
            "{sent:?}"
        );
        assert_eq!(keys.old_keys(NODE), [(0, old_key.clone())]);
    }
    let new_key = keys.key(NODE).unwrap().unwrap();
    let public = hub.signing_public().unwrap();
    report[usize::from(slot)] = info(1, fingerprint(new_key.as_bytes()), fingerprint(&public));
    let sent = hub.node_slots(NODE, &report);
    assert_eq!(sent, [Message::SlotDisable { slot: 0 }]);
    assert!(keys.old_keys(NODE).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Server `id`'s status, as it arrives: on a link that is up.
fn say_status(hub: &Arc<Computers>, id: &str, status: &Value) {
    if !hub.inner().joined.contains_key(id) {
        let mut peer = Computers::new_peer(id.into(), "127.0.0.1:1".parse().unwrap());
        peer.state = LinkState::Connected;
        hub.inner().joined.insert(id.into(), peer);
    }
    let mut status = status.clone();
    status["t"] = json!("status");
    for part in request(&status) {
        hub.cluster_in(id, true, &part);
    }
}

#[test]
fn a_server_whose_clock_is_off_is_shown() {
    let hub = member_hub();
    let ahead = |status: Value| {
        say_status(&hub, OTHER, &status);
        let all = hub.cluster_json(Instant::now());
        let members = all["members"].as_array().cloned().unwrap_or_default();
        let member = members.into_iter().find(|m| m["id"] == OTHER);
        member.map_or(json!("no member"), |m| m["clock_ahead_s"].clone())
    };
    assert_eq!(ahead(json!({})), Value::Null, "an older server doesn't say");
    assert_eq!(ahead(json!({ CLOCK: clock_ms() + 2_000 })), Value::Null);
    let slow = ahead(json!({ CLOCK: clock_ms() - 32_000 }));
    assert!(slow.as_i64().is_some_and(|s| (-34..=-32).contains(&s)));
    assert_eq!(
        ahead(json!({ CLOCK: clock_ms() })),
        Value::Null,
        "put right"
    );
}

#[test]
fn a_holder_is_the_first_server_that_says_so_and_is_still_a_member() {
    const NODE: &str = "2307530000006681";
    const PAD: &str = "28:CD:C1:00:00:D3";
    let hub = member_hub();
    let status = |live: bool| {
        json!({
            "nodes": [{"serial": NODE, "plugged_in": live}],
            "devices": [{"address": PAD, "connected": live}],
        })
    };
    say_status(&hub, NEW, &status(false));
    assert_eq!(hub.holder_of_node(NODE), None, "listed, not held");
    assert_eq!(hub.holder_of_device(PAD), None);
    say_status(&hub, FOR, &status(true));
    say_status(&hub, OTHER, &status(true));
    assert_eq!(hub.holder_of_node(NODE).as_deref(), Some(OTHER));
    assert_eq!(hub.holder_of_device(PAD).as_deref(), Some(OTHER));
    let mut gone = hub.members().remove(OTHER).unwrap();
    gone.removed = true;
    hub.publish(&format!("{MEMBERS}{OTHER}"), Some(gone.to_value()));
    assert_eq!(hub.holder_of_node(NODE).as_deref(), Some(FOR));
    let ids: Vec<String> = hub.remote_status().into_iter().map(|s| s.0).collect();
    assert_eq!(ids, [NEW, FOR]);
}

#[test]
fn a_device_set_to_a_console_plays_on_the_server_holding_its_node() {
    const NODE: &str = "28CDC10000A1";
    use crate::computers::Target;
    const PAD: [u8; 6] = [0x28, 0xCD, 0xC1, 0, 0, 0xD3];
    let hub = member_hub();
    let status = |console: Value| json!({"nodes": [{"serial": NODE, "plugged_in": true, "console": console}]});
    let mut config = crate::settings::Config::default();
    let text = crate::hex::address_text(&PAD);
    config.devices.entry(text).or_default().computer = format!("node:{NODE}");
    let target = || hub.target(&config, &PAD, Instant::now());
    assert_eq!(target(), Target::Here, "nobody has it");
    say_status(&hub, OTHER, &status(Value::Null));
    assert_eq!(target(), Target::Here, "a PC's node");
    let before = hub.epoch();
    say_status(&hub, OTHER, &status(json!({"connected": true})));
    assert_ne!(hub.epoch(), before, "devices are placed again");
    assert_eq!(target(), Target::On(OTHER.into()));
    let before = hub.epoch();
    say_status(
        &hub,
        OTHER,
        &status(json!({"connected": true, "playing": 1})),
    );
    assert_eq!(hub.epoch(), before, "nothing to move for");
    say_status(&hub, OTHER, &json!({"nodes": []}));
    assert_eq!(target(), Target::Here);
}

#[test]
fn a_quick_switch_request_comes_with_the_member_that_sent_it() {
    let hub = member_hub();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = asked.clone();
    hub.set_quick(Arc::new(move |from, id, device| {
        assert_eq!(device, "28:CD:C1:00:00:A1");
        lock(&kept).push((from.to_owned(), id.to_owned()));
    }));
    // Who asks is who the link is with, whatever the message says.
    for part in request(&json!({"t": "quick", "id": "0000000a", "from": OTHER,
                                         "device": "28:CD:C1:00:00:A1"}))
    {
        assert!(hub.cluster_in(NEW, true, &part).is_empty());
    }
    for part in request(&json!({"t": "quick", "id": "0000000b"})) {
        hub.cluster_in("RC00000000000099", true, &part); // not a member
    }
    assert_eq!(*lock(&asked), [(NEW.to_owned(), "0000000a".to_owned())]);
}

#[test]
fn asking_for_the_others_status_doesnt_copy_it() {
    let hub = member_hub();
    say_status(&hub, NEW, &json!({"nodes": [], "devices": []}));
    let (first, second) = (hub.remote_status(), hub.remote_status());
    assert!(Arc::ptr_eq(&first[0].2, &second[0].2));
}

#[test]
fn a_client_links_nobody_and_asks_for_no_new_keys() {
    let (hub, keys, dir) = hub_with_keys("client-asks");
    hub.inner().keys = Some(Arc::new(keys));
    let mut client = hub.members().remove(NEW).unwrap();
    client.client = true;
    hub.publish(&format!("{MEMBERS}{NEW}"), Some(client.to_value()));
    let ask = |from: &str, body: &Value| {
        let parts = request(body);
        parts
            .iter()
            .flat_map(|part| hub.cluster_in(from, true, part))
            .count()
    };
    // A code lets the member it's for link here, as whoever it says.
    let code = json!({"t": "code_for", "for": FOR});
    assert_eq!(ask(NEW, &code), 0);
    assert!(lock(&hub.desk).open_for(Instant::now()).is_none());
    assert_eq!(ask(OTHER, &code), 1, "a server is given one");
    assert_eq!(ask(NEW, &json!({"t": "rotate"})), 0);
    assert!(lock(&hub.cluster).rotated_for.is_none());
    assert_eq!(
        ask(NEW, &json!({"t": "introduce", "id": "RC00000000000099"})),
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_shared_secret_is_the_servers_and_a_client_gets_a_nodes_key_only_from_them() {
    const NODE: &str = "2307530000006681";
    let (hub, keys, dir) = hub_with_keys("shared-clients");
    hub.keep_shared_slot(&keys, &hub.members());
    let first = hub.shared_slot().unwrap();
    assert!(first.known_to.contains(NEW));
    let mut client = hub.members().remove(NEW).unwrap();
    client.client = true;
    hub.publish(&format!("{MEMBERS}{NEW}"), Some(client.to_value()));
    // A server of 0.9.4 would give clients the next one too: not yet.
    say_status(&hub, OTHER, &json!({CLIENTS_APART: true}));
    say_status(&hub, FOR, &json!({}));
    hub.inner().id = "RC00000000000000".into(); // the first, which does it
    hub.admit("RC00000000000000", "ME");
    hub.keep_shared_slot(&keys, &hub.members());
    assert!(hub.shared_slot().unwrap().secrets == first.secrets);
    say_status(&hub, FOR, &json!({CLIENTS_APART: true}));
    say_status(&hub, "RC000000000000AA", &json!({CLIENTS_APART: true}));
    hub.keep_shared_slot(&keys, &hub.members());
    let second = hub.shared_slot().unwrap();
    assert!(second.secrets[0] != first.secrets[0] && !second.known_to.contains(NEW));
    assert!(
        second.secrets[1] == first.secrets[0],
        "for nodes that are off"
    );
    hub.keep_shared_slot(&keys, &hub.members());
    assert!(hub.shared_slot().unwrap() == second, "once");

    // The client holds a node: its key in that slot, not the secret.
    let check = |from: &str| {
        let body = json!({"t": "check", "node": NODE, "slot": SHARED_SLOT, "state": 0});
        let parts = request(&body);
        parts
            .iter()
            .flat_map(|part| hub.cluster_in(from, true, part))
            .collect::<Vec<_>>()
    };
    assert!(check(NEW).is_empty(), "it holds none");
    let holds = json!({"nodes": [{"serial": NODE, "plugged_in": true}]});
    say_status(&hub, NEW, &holds);
    let [Message::Cluster { body, .. }] = &check(NEW)[..] else {
        panic!("no answer");
    };
    let fill: Value = serde_json::from_slice(&body.0).unwrap();
    let key = shared_slot::node_key(&second.secrets[0], NODE);
    assert_eq!(fill["link_key"], hex(key.as_bytes()));
    // Not for one another server holds, whatever the client says.
    say_status(&hub, OTHER, &holds);
    assert!(check(NEW).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_is_there_while_its_link_is_up_not_while_its_statuses_are_new() {
    let hub = member_hub();
    let mut peer = Computers::new_peer(OTHER.into(), "127.0.0.1:1".parse().unwrap());
    peer.state = LinkState::Connecting;
    hub.inner().joined.insert(OTHER.into(), peer);
    let said = json!({"nodes": [{"serial": "N1", "plugged_in": true}], "devices": [],
            "version": "0.9.0", "automations": {}, KEEPS_STATUS: true});
    // Said long ago: 0.9.0 forgot a server 6 s after its last status.
    let long_ago = Instant::now()
        .checked_sub(Duration::from_secs(60))
        .unwrap_or_else(Instant::now);
    lock(&hub.cluster)
        .remote
        .insert(OTHER.into(), (long_ago, Arc::new(said)));
    assert!(hub.fresh_status().is_empty(), "no link yet");
    hub.set_state(OTHER, LinkState::Connected);
    let fresh = hub.fresh_status();
    assert_eq!(fresh.len(), 1, "the link is up, however old the status");
    assert_eq!(fresh[0].1["nodes"][0]["serial"], "N1");
    // The link goes: its nodes go with it, what kind of server it is stays.
    hub.set_state(OTHER, LinkState::Connecting);
    assert!(hub.fresh_status().is_empty());
    hub.set_state(OTHER, LinkState::Connected);
    assert!(
        hub.fresh_status().is_empty(),
        "what it said on the last link says nothing of now"
    );
    let cluster = lock(&hub.cluster);
    let kept = &cluster.remote[OTHER].1;
    assert_eq!(kept["version"], "0.9.0");
    assert!(kept["automations"].is_object());
    assert!(kept["nodes"].is_null());
}

#[test]
fn a_status_goes_every_time_to_an_older_server_and_on_change_to_one_that_keeps_it() {
    let hub = member_hub();
    let up = Instant::now();
    let linked = vec![(OTHER.to_owned(), up), (NEW.to_owned(), up)];
    let says = |id: &str, status: Value| {
        let said = (Instant::now(), Arc::new(status));
        lock(&hub.cluster).remote.insert(id.into(), said);
    };
    // Neither has said anything yet: both are told.
    assert_eq!(hub.status_due("a", &linked, up), [OTHER, NEW]);
    says(OTHER, json!({"version": "0.9.0"}));
    says(NEW, json!({"version": "0.9.1", KEEPS_STATUS: true}));
    let t = |secs| up + Duration::from_secs(secs);
    // Unchanged: only the older one, which would forget this server.
    assert_eq!(hub.status_due("a", &linked, t(2)), [OTHER]);
    assert_eq!(hub.status_due("a", &linked, t(4)), [OTHER]);
    // Changed: both; and unchanged again.
    assert_eq!(hub.status_due("b", &linked, t(6)), [OTHER, NEW]);
    assert_eq!(hub.status_due("b", &linked, t(8)), [OTHER]);
    // A new link to the one that keeps it: it has nothing of this one.
    let again = vec![(OTHER.to_owned(), up), (NEW.to_owned(), t(9))];
    assert_eq!(hub.status_due("b", &again, t(10)), [OTHER, NEW]);
    assert_eq!(hub.status_due("b", &again, t(12)), [OTHER]);
    // Now and then all the same.
    let late = t(12) + STATUS_AGAIN;
    assert_eq!(hub.status_due("b", &again, late), [OTHER, NEW]);
    // Its link went down: until it speaks on the next, it's told each time.
    hub.status_gone(NEW);
    assert_eq!(
        hub.status_due("b", &again, late + Duration::from_secs(2)),
        [OTHER, NEW]
    );
    assert_eq!(
        hub.status_due("b", &again, late + Duration::from_secs(4)),
        [OTHER, NEW]
    );
}

#[test]
fn the_linked_server_with_the_lowest_id_that_isnt_a_client_chooses_rooms() {
    let hub = member_hub();
    hub.inner().id = "RC000000000000AA".into();
    let link = |id: &str, state| {
        let mut peer = Computers::new_peer(id.into(), "127.0.0.1:1".parse().unwrap());
        peer.state = state;
        hub.inner().joined.insert(id.into(), peer);
    };
    assert_eq!(hub.room_chooser(), None, "alone");
    link(OTHER, LinkState::Connected);
    link(NEW, LinkState::Connecting);
    assert_eq!(hub.room_chooser().as_deref(), Some(OTHER));
    link(NEW, LinkState::Connected);
    assert_eq!(hub.room_chooser().as_deref(), Some(NEW));
    // Automations: not one from before them.
    assert_eq!(hub.runner_for(false).as_deref(), Some(NEW));
    let says = |status: Value| {
        let said = (Instant::now(), Arc::new(status));
        lock(&hub.cluster).remote.insert(NEW.into(), said);
    };
    says(json!({"nodes": []}));
    assert_eq!(hub.runner_for(false).as_deref(), Some(OTHER));
    assert_eq!(hub.room_chooser().as_deref(), Some(NEW));
    says(json!({"automations": {}}));
    assert_eq!(hub.runner_for(true).as_deref(), Some(NEW));
    let mut client = hub.members().remove(NEW).unwrap();
    client.client = true;
    hub.publish(&format!("{MEMBERS}{NEW}"), Some(client.to_value()));
    assert_eq!(hub.room_chooser().as_deref(), Some(OTHER));
    // This one, when its id is lower than theirs.
    hub.inner().id = "RC00000000000000".into();
    assert_eq!(hub.room_chooser(), None);
}

const SEEN_NODE: &str = "2307530000006681";
const SEEN_KEY: &str = "nodes/2307530000006681";

fn status_of_node(live: bool) -> Value {
    let nodes = if live {
        json!([{"serial": SEEN_NODE, "plugged_in": true, "link": "wifi",
                    "via": {"link": "wifi", "where": "192.168.1.60:51234"}}])
    } else {
        json!([])
    };
    json!({ "nodes": nodes, "devices": [] })
}

/// The node's `last` in the table.
fn last_of(hub: &Computers) -> Option<Last> {
    Last::of_item(&hub.sharing.get(SEEN_KEY)?)
}

#[test]
fn a_node_is_recorded_when_it_connects_again_only_after_ten_minutes_and_when_it_stops() {
    let hub = member_hub();
    hub.inner().id = "RC000000000000AA".into();
    hub.remember_nodes(&status_of_node(true));
    let first = last_of(&hub).unwrap();
    assert_eq!(first.server, "RC000000000000AA");
    assert_eq!(first.via.link, "wifi");
    assert_eq!(first.via.place.as_deref(), Some("192.168.1.60:51234"));
    assert_eq!(hub.sharing.get(SEEN_KEY).unwrap()["since"], first.at);
    // Connected on: not written again.
    thread::sleep(Duration::from_millis(5));
    hub.remember_nodes(&status_of_node(true));
    assert_eq!(last_of(&hub).unwrap().at, first.at);
    // Gone: the time it stopped.
    hub.remember_nodes(&status_of_node(false));
    let stopped = last_of(&hub).unwrap();
    assert!(stopped.at > first.at);
    assert_eq!(stopped.via, first.via);
    assert_eq!(hub.sharing.get(SEEN_KEY).unwrap()["since"], first.at);
}

#[test]
fn a_node_that_was_forgotten_or_moved_on_isnt_written_when_it_stops() {
    let hub = member_hub();
    hub.inner().id = "RC000000000000AA".into();
    hub.remember_nodes(&status_of_node(true));
    hub.forget_known_node(SEEN_NODE);
    hub.remember_nodes(&status_of_node(false));
    assert!(hub.sharing.get(SEEN_KEY).is_none(), "not brought back");
    // Held by another server by the time this one sees it stop.
    hub.remember_nodes(&status_of_node(true));
    let theirs = Last {
        at: crate::share::now_ms() + 1000,
        server: OTHER.into(),
        via: Via::new("usb", Some("USB")),
    };
    hub.publish(SEEN_KEY, Some(last_seen::with_last(None, &theirs)));
    hub.remember_nodes(&status_of_node(false));
    assert_eq!(last_of(&hub), Some(theirs));
}

#[test]
fn a_nodes_last_names_its_server_unless_it_left_the_cluster() {
    let hub = member_hub();
    hub.inner().id = "RC000000000000AA".into();
    // From before `last` existed: nothing to say.
    hub.publish(SEEN_KEY, Some(json!({"since": 1})));
    assert_eq!(hub.last_seen(SEEN_NODE), None);
    let last = |server: &str| Last {
        at: 1_766_500_300_000,
        server: server.into(),
        via: Via::new("wifi", Some("192.168.1.60:51234")),
    };
    hub.publish(SEEN_KEY, Some(last_seen::with_last(None, &last(OTHER))));
    let (seen, name, this) = hub.last_seen(SEEN_NODE).unwrap();
    assert_eq!(
        (seen, name.as_deref(), this),
        (last(OTHER), Some(OTHER), false)
    );
    hub.publish(
        SEEN_KEY,
        Some(last_seen::with_last(None, &last("RC000000000000AA"))),
    );
    assert!(hub.last_seen(SEEN_NODE).unwrap().2, "this one");
    // The server was removed.
    hub.publish(SEEN_KEY, Some(last_seen::with_last(None, &last(OTHER))));
    let mut gone = hub.members().remove(OTHER).unwrap();
    gone.removed = true;
    hub.publish(&format!("{MEMBERS}{OTHER}"), Some(gone.to_value()));
    let (_, name, this) = hub.last_seen(SEEN_NODE).unwrap();
    assert_eq!((name, this), (None, false));
}

#[test]
fn a_node_with_no_home_stays_and_one_going_home_is_let_go() {
    const NODE: &str = "2307530000006681";
    let hub = member_hub();
    hub.inner().id = "RC000000000000AA".into();
    assert!(!hub.leaves_for_home(NODE, None));
    assert!(
        !hub.leaves_for_home(NODE, Some(NEW)),
        "its home isn't linked"
    );
    let mut peer = Computers::new_peer("Desk".into(), "127.0.0.1:1".parse().unwrap());
    peer.state = LinkState::Connected;
    hub.inner().joined.insert(NEW.into(), peer);
    assert!(hub.leaves_for_home(NODE, Some(NEW)));
    assert!(lock(&hub.cluster).homing.contains_key(NODE));
    // At home for long, it isn't called back when it restarts there.
    let long_ago = Instant::now().checked_sub(HOME_WAIT * 2).unwrap();
    let let_go = |called| {
        let let_go = Homing::Released {
            at: long_ago,
            called,
        };
        lock(&hub.cluster).homing.insert(NODE.into(), let_go);
    };
    let_go(true);
    let holds = |plugged_in: bool| {
        let status = json!({"nodes": [{"serial": NODE, "plugged_in": plugged_in}]});
        let entry = (Instant::now(), Arc::new(status));
        lock(&hub.cluster).remote.insert(NEW.into(), entry);
    };
    holds(true);
    assert!(hub.leaves_for_home(NODE, Some(NEW)));
    holds(false);
    assert!(hub.leaves_for_home(NODE, Some(NEW)), "restarting there");
    assert!(!hub.leaves_for_home(NODE, None), "its home was taken away");
    assert!(lock(&hub.cluster).homing.is_empty(), "and starts afresh");
    // Unplugged: this server may call it again, but sends it home when it
    // turns up, however long that took.
    let_go(false);
    assert!(!hub.leaves_for_home(NODE, Some(NEW)), "not heard of");
    assert!(!hub.leaves_for_home(NODE, Some(NEW)), "still not");
    assert!(hub.node_calls(NODE, Some(NEW)), "plugged in again");
    assert!(hub.leaves_for_home(NODE, Some(NEW)), "no beacons meanwhile");
    // On, but its home can't be reached: it's kept for a while.
    let_go(true);
    assert!(!hub.leaves_for_home(NODE, Some(NEW)));
    assert!(!hub.node_calls(NODE, Some(NEW)), "taken when it calls");
}
