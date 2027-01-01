use super::*;
use crate::settings::DeviceSettings;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Default)]
struct Store(Arc<Mutex<Config>>);

impl SettingsIo for Store {
    fn read(&self) -> Config {
        lock(&self.0).clone()
    }
    fn write(&self, base: &Config, next: Config) -> bool {
        let mut config = lock(&self.0);
        *config = keep_edits_since(base, &config, next);
        true
    }
}

impl Store {
    fn edit(&self, f: impl FnOnce(&mut Config)) {
        f(&mut lock(&self.0));
    }
    fn get(&self) -> Config {
        lock(&self.0).clone()
    }
}

fn joining(adopting: bool) -> Option<Adopting> {
    adopting.then_some(Adopting::Join)
}

fn computer(id: &str, adopting: bool) -> (Sharing, Store) {
    let store = Store::default();
    let sharing = Sharing::default();
    sharing.start(id, None, Box::new(store.clone()), joining(adopting));
    (sharing, store)
}

/// Delivers `parts` from `from` to `to`, and the answers back, until
/// quiet; pass-ons are dropped (two computers).
fn deliver(from: (&str, &Sharing), to: (&str, &Sharing), parts: Vec<Message>) {
    let mut back = Vec::new();
    for part in &parts {
        back.extend(to.1.receive(from.0, false, part).replies);
    }
    if !back.is_empty() {
        deliver(to, from, back);
    }
}

fn link(a: (&str, &Sharing), b: (&str, &Sharing)) {
    deliver(a, b, a.1.greeting(b.0));
    deliver(b, a, b.1.greeting(a.0));
}

fn device(name: &str, computer: &str) -> DeviceSettings {
    DeviceSettings {
        name: Some(name.into()),
        computer: computer.into(),
        ..DeviceSettings::default()
    }
}

#[test]
fn local_fields_stay_and_this_travels_as_the_id() {
    let mut config = Config::default();
    config.settings.network.port = 50000;
    config.settings.computers.default = "this".into();
    config.devices.insert("AA".into(), device("pad", "this"));
    let doc = to_shared(&config, "RC0000000000000A");
    assert!(doc.pointer("/network/port").is_none());
    assert!(doc.get("general").is_none());
    assert_eq!(
        doc.pointer("/computers/default"),
        Some(&json!("RC0000000000000A"))
    );
    assert_eq!(
        doc.pointer("/devices/AA/computer"),
        Some(&json!("RC0000000000000A"))
    );
    let mut other = Config::default();
    other.settings.network.port = 47130;
    let there = from_shared(&doc, &other, "RC0000000000000B").unwrap();
    assert_eq!(there.settings.network.port, 47130, "its own port");
    assert_eq!(there.devices["AA"].computer, "RC0000000000000A");
    let back = from_shared(&doc, &config, "RC0000000000000A").unwrap();
    assert_eq!(back, config, "round trip at home");
}

#[test]
fn a_change_on_one_computer_reaches_the_other() {
    let (a, a_store) = computer("RC0000000000000A", false);
    let (b, b_store) = computer("RC0000000000000B", true);
    a_store.edit(|c| c.settings.controllers.rumble = 30);
    b_store.edit(|c| c.settings.controllers.rumble = 99);
    b_store.edit(|c| c.settings.network.port = 50001);
    a.tick(1_000);
    b.tick(2_000);
    link(("RC0000000000000A", &a), ("RC0000000000000B", &b));
    assert_eq!(
        b_store.get().settings.controllers.rumble,
        30,
        "B adopted A's"
    );
    assert_eq!(
        b_store.get().settings.network.port,
        50001,
        "but kept its port"
    );
    // From now on B shares too: its edit reaches A as a live change.
    b_store.edit(|c| {
        c.devices.insert("AA".into(), device("den pad", "this"));
    });
    let live = b.tick(3_000);
    assert!(!live.is_empty());
    let mut pass = Vec::new();
    for part in &live {
        pass.extend(a.receive("RC0000000000000B", true, part).pass_on);
    }
    assert!(!pass.is_empty(), "taken: passed on to others");
    let on_a = a_store.get();
    assert_eq!(on_a.devices["AA"].name.as_deref(), Some("den pad"));
    assert_eq!(
        on_a.devices["AA"].computer, "RC0000000000000B",
        "B's id on A"
    );
    // Nothing echoes back: A's next tick has nothing new.
    assert!(a.tick(4_000).is_empty());
}

#[test]
fn a_device_moved_on_after_its_player_was_set_where_it_played() {
    // The multi-computer test: main sends a pad to desk, desk pins
    // its player, then main sends it to den.
    const MAIN: &str = "RC0000000000000A";
    const DESK: &str = "RC0000000000000B";
    const DEN: &str = "RC0000000000000C";
    let (a, a_store) = computer(MAIN, false);
    let (b, b_store) = computer(DESK, false);
    a.tick(1_000);
    b.tick(1_000);
    link((MAIN, &a), (DESK, &b));
    let send = |from: (&str, &Sharing), to: (&str, &Sharing), now: u64| {
        let live = from.1.tick(now);
        for part in &live {
            let _ = to.1.receive(from.0, true, part);
        }
    };
    a_store.edit(|c| {
        c.devices.insert("AA".into(), device("pad", DESK));
    });
    send((MAIN, &a), (DESK, &b), 2_000);
    assert_eq!(b_store.get().devices["AA"].computer, "this");
    b_store.edit(|c| c.devices.get_mut("AA").unwrap().player = "3".into());
    send((DESK, &b), (MAIN, &a), 3_000);
    assert_eq!(a_store.get().devices["AA"].player, "3");
    assert_eq!(a_store.get().devices["AA"].computer, DESK);
    a_store.edit(|c| c.devices.get_mut("AA").unwrap().computer = DEN.into());
    send((MAIN, &a), (DESK, &b), 4_000);
    assert_eq!(b_store.get().devices["AA"].computer, DEN, "desk follows");
    send((DESK, &b), (MAIN, &a), 5_000);
    send((MAIN, &a), (DESK, &b), 6_000);
    assert_eq!(a_store.get().devices["AA"].computer, DEN, "main keeps den");
    assert_eq!(a_store.get().devices["AA"].player, "3");
}

#[test]
fn quick_switches_are_added_edited_and_removed_everywhere() {
    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";
    let (a, a_store) = computer(A, false);
    let (b, b_store) = computer(B, false);
    a.tick(1_000);
    b.tick(1_000);
    link((A, &a), (B, &b));
    let send = |from: (&str, &Sharing), to: (&str, &Sharing), now: u64| {
        for part in &from.1.tick(now) {
            let _ = to.1.receive(from.0, true, part);
        }
    };
    let switch = serde_json::json!({
        "name": "Desk", "devices": ["28:CD:C1:00:00:A1"], "device": "28:CD:C1:00:00:A1",
        "buttons": ["pad:LB", "pad:RB"], "computers": [B, A],
    });
    a_store.edit(|c| c.patch_quick_switch("0000000a", &switch).unwrap());
    send((A, &a), (B, &b), 2_000);
    let on_b = b_store.get().quick_switches["0000000a"].clone();
    assert_eq!(on_b, a_store.get().quick_switches["0000000a"]);
    assert_eq!(on_b.computers, [B, A], "ids, on every server alike");

    // Two servers change different parts: both stay.
    a_store.edit(|c| c.quick_switches.get_mut("0000000a").unwrap().hold_ms = 900);
    b_store.edit(|c| c.quick_switches.get_mut("0000000a").unwrap().name = "Den".into());
    send((A, &a), (B, &b), 3_000);
    send((B, &b), (A, &a), 4_000);
    link((A, &a), (B, &b)); // what crossed on the way
    for store in [&a_store, &b_store] {
        let kept = store.get().quick_switches["0000000a"].clone();
        assert_eq!((kept.hold_ms, kept.name.as_str()), (900, "Den"));
    }

    b_store.edit(|c| c.quick_switches.clear());
    send((B, &b), (A, &a), 5_000);
    assert!(a_store.get().quick_switches.is_empty());
}

#[test]
fn an_edit_made_while_a_change_is_applied_is_kept() {
    // Main read its settings, desk's player pin came in, and meanwhile
    // the window sent the pad to den: both stay.
    let mut base = Config::default();
    base.devices
        .insert("AA".into(), device("pad", "RC0000000000000B"));
    let mut current = base.clone();
    current.devices.get_mut("AA").unwrap().computer = "RC0000000000000C".into();
    let mut next = base.clone();
    next.devices.get_mut("AA").unwrap().player = "3".into();
    let merged = keep_edits_since(&base, &current, next.clone());
    assert_eq!(merged.devices["AA"].computer, "RC0000000000000C");
    assert_eq!(merged.devices["AA"].player, "3");
    // Nothing edited meanwhile: the table's settings as they are.
    assert_eq!(keep_edits_since(&base, &base, next.clone()), next);
}

#[test]
fn devices_added_or_removed_meanwhile_stay_so() {
    let mut base = Config::default();
    base.devices.insert("AA".into(), device("pad", "this"));
    let mut current = base.clone();
    current
        .devices
        .insert("BB".into(), device("new pad", "this"));
    current.devices.remove("AA");
    let mut next = base.clone();
    next.devices
        .insert("CC".into(), device("their pad", "this"));
    let merged = keep_edits_since(&base, &current, next);
    assert!(merged.devices.contains_key("BB"), "added here");
    assert!(!merged.devices.contains_key("AA"), "removed here");
    assert!(merged.devices.contains_key("CC"), "added there");
}

#[test]
fn an_edit_not_yet_ticked_survives_a_change_from_elsewhere() {
    let (a, a_store) = computer("RC0000000000000A", false);
    let (b, b_store) = computer("RC0000000000000B", false);
    a.tick(1_000);
    b.tick(1_000);
    link(("RC0000000000000A", &a), ("RC0000000000000B", &b));
    // A edits, and before its next tick a change from B arrives.
    a_store.edit(|c| c.settings.players.on_leave = "close".into());
    b_store.edit(|c| c.settings.controllers.rumble = 5);
    let from_b = b.tick(2_000);
    let mut back = Vec::new();
    for part in &from_b {
        back.extend(a.receive("RC0000000000000B", true, part).replies);
    }
    let on_a = a_store.get();
    assert_eq!(on_a.settings.players.on_leave, "close", "A's edit kept");
    assert_eq!(on_a.settings.controllers.rumble, 5, "B's change taken");
    // A's edit went back to B with the answer.
    for part in &back {
        b.receive("RC0000000000000A", false, part);
    }
    assert_eq!(b_store.get().settings.players.on_leave, "close");
}

/// A store with pairings and an identity, as the window's books hold
/// them.
type BookState = (serde_json::Map<String, Value>, Option<String>);
#[derive(Clone, Default)]
struct Books(Arc<Mutex<BookState>>);

struct WithBooks(Store, Books);

impl SettingsIo for WithBooks {
    fn read(&self) -> Config {
        self.0.read()
    }
    fn write(&self, base: &Config, next: Config) -> bool {
        self.0.write(base, next)
    }
    fn read_bonds(&self) -> Value {
        Value::Object(lock(&self.1 .0).0.clone())
    }
    fn bond(&self, address: &str, bond: Option<&Value>) -> bool {
        let mut books = lock(&self.1 .0);
        match bond {
            Some(bond) => books.0.insert(address.into(), bond.clone()),
            None => books.0.remove(address),
        };
        true
    }
    fn read_identity(&self) -> Option<String> {
        lock(&self.1 .0).1.clone()
    }
    fn identity(&self, identity: &str) {
        lock(&self.1 .0).1 = Some(identity.into());
    }
}

fn computer_with_books(id: &str, adopting: bool) -> (Sharing, Books) {
    let books = Books::default();
    let sharing = Sharing::default();
    sharing.start(
        id,
        None,
        Box::new(WithBooks(Store::default(), books.clone())),
        joining(adopting),
    );
    (sharing, books)
}

#[test]
fn pairings_and_the_identity_are_shared_and_merged_on_joining() {
    let (a, a_books) = computer_with_books("RC0000000000000A", false);
    let (b, b_books) = computer_with_books("RC0000000000000B", true);
    lock(&a_books.0).0.insert(
        "AA:AA:AA:AA:AA:AA".into(),
        json!({"record": "a1", "name": "pad"}),
    );
    lock(&a_books.0).1 = Some("1d".into());
    // B, joining, has a pairing of its own: kept, and shared once caught up.
    lock(&b_books.0).0.insert(
        "BB:BB:BB:BB:BB:BB".into(),
        json!({"record": "b1", "name": ""}),
    );
    a.tick(1_000);
    b.tick(1_000);
    link(("RC0000000000000A", &a), ("RC0000000000000B", &b));
    assert_eq!(lock(&b_books.0).0["AA:AA:AA:AA:AA:AA"]["record"], "a1");
    assert_eq!(
        lock(&b_books.0).1.as_deref(),
        Some("1d"),
        "the cluster's identity"
    );
    let from_b = b.tick(2_000);
    for part in &from_b {
        a.receive("RC0000000000000B", true, part);
    }
    assert_eq!(lock(&a_books.0).0["BB:BB:BB:BB:BB:BB"]["record"], "b1");
    // Forgotten on A: forgotten on B.
    lock(&a_books.0).0.remove("AA:AA:AA:AA:AA:AA");
    for part in &a.tick(3_000) {
        b.receive("RC0000000000000A", false, part);
    }
    assert!(!lock(&b_books.0).0.contains_key("AA:AA:AA:AA:AA:AA"));
    // The records live only under the secret prefix.
    assert!(a
        .changes()
        .iter()
        .filter(|c| c.key.contains("record"))
        .all(|c| c.key.starts_with(crate::share::SECRET_PREFIX)));
}

#[test]
fn a_joining_computer_gives_up_its_own_identity() {
    let (a, a_books) = computer_with_books("RC0000000000000A", false);
    let (b, b_books) = computer_with_books("RC0000000000000B", true);
    lock(&a_books.0).1 = Some("1d".into());
    lock(&b_books.0).1 = Some("2e".into());
    a.tick(1_000);
    b.tick(1_000);
    link(("RC0000000000000A", &a), ("RC0000000000000B", &b));
    for part in &b.tick(2_000) {
        a.receive("RC0000000000000B", true, part);
    }
    a.tick(3_000);
    assert_eq!(lock(&b_books.0).1.as_deref(), Some("1d"), "B took it");
    assert_eq!(lock(&a_books.0).1.as_deref(), Some("1d"), "A kept it");
}

#[test]
fn an_identity_other_than_the_clusters_is_never_shared() {
    let (a, books) = computer_with_books("RC0000000000000A", false);
    lock(&books.0).1 = Some("1d".into());
    a.tick(1_000);
    lock(&books.0).1 = Some("2e".into());
    a.tick(2_000);
    assert_eq!(a.get(IDENTITY), Some(json!("1d")));
    assert_eq!(lock(&books.0).1.as_deref(), Some("1d"));
}

/// The MQTT secrets as a store keeps them (password record, id key).
type MqttState = (Option<String>, Option<String>);
#[derive(Clone, Default)]
struct MqttBooks(Arc<Mutex<MqttState>>);

struct WithMqtt(Store, MqttBooks);

impl SettingsIo for WithMqtt {
    fn read(&self) -> Config {
        self.0.read()
    }
    fn write(&self, base: &Config, next: Config) -> bool {
        self.0.write(base, next)
    }
    fn read_mqtt(&self) -> MqttSecrets {
        let books = lock(&self.1 .0);
        MqttSecrets {
            password: books.0.clone().map(zeroize::Zeroizing::new),
            id_key: books.1.clone().map(zeroize::Zeroizing::new),
            password_unread: false,
        }
    }
    fn mqtt(&self, password: Option<Option<&str>>, id_key: Option<&str>) -> bool {
        let mut books = lock(&self.1 .0);
        if let Some(password) = password {
            books.0 = password.map(str::to_owned);
        }
        if let Some(key) = id_key {
            books.1 = Some(key.to_owned());
        }
        true
    }
}

#[test]
fn a_password_that_cant_be_read_for_a_while_isnt_shared_as_removed() {
    let kept = Kept::default();
    kept.edit(|k| k.mqtt.password = Some("record".to_owned().into()));
    let a = server("RC0000000000000A", &kept, None, None);
    a.tick(1_000);
    assert_eq!(a.get(MQTT_PASSWORD), Some(json!("record")));
    kept.edit(|k| {
        k.mqtt.password = None;
        k.mqtt.password_unread = true;
    });
    a.tick(2_000);
    assert_eq!(a.get(MQTT_PASSWORD), Some(json!("record")), "kept");
    // Really removed, whether or not it could be read in between.
    kept.edit(|k| k.mqtt.password_unread = false);
    a.tick(3_000);
    assert_eq!(a.get(MQTT_PASSWORD), None);
}

#[test]
fn old_home_assistant_overrides_are_removed_and_real_ones_kept() {
    let (a, _store) = computer("RC0000000000000A", false);
    let now = share::now_ms();
    a.tick(now);
    {
        let mut guard = lock(&a.state);
        let state = guard.as_mut().unwrap();
        for (key, value) in [
            ("per_server/RC0000000000000B/mqtt/base_topic", json!("old")),
            (
                "per_server/RC0000000000000B/general/autostart",
                json!(false),
            ),
            ("per_server/RC0000000000000B/future/thing", json!(1)),
        ] {
            state.table.set(key, value, &mut state.clock, now);
        }
    }
    let changes = a.tick(now + PRUNE_EVERY_MS);
    assert!(!changes.is_empty(), "the removal is sent on");
    let guard = lock(&a.state);
    let table = &guard.as_ref().unwrap().table;
    assert_eq!(
        table.get("per_server/RC0000000000000B/mqtt/base_topic"),
        None
    );
    assert_eq!(
        table.get("per_server/RC0000000000000B/general/autostart"),
        Some(&json!(false))
    );
    assert_eq!(
        table.get("per_server/RC0000000000000B/future/thing"),
        Some(&json!(1)),
        "a newer build's field"
    );
}

#[test]
fn home_assistant_is_one_setup_for_the_cluster() {
    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";
    let (a_store, b_store) = (Store::default(), Store::default());
    let (a_books, b_books) = (MqttBooks::default(), MqttBooks::default());
    let (a, b) = (Sharing::default(), Sharing::default());
    a.start(
        A,
        None,
        Box::new(WithMqtt(a_store.clone(), a_books.clone())),
        None,
    );
    b.start(
        B,
        None,
        Box::new(WithMqtt(b_store.clone(), b_books.clone())),
        Some(Adopting::Join),
    );
    a_store.edit(|c| c.settings.mqtt.host = "broker.lan".into());
    a_store.edit(|c| c.settings.mqtt.ca_file = "C:\\a.pem".into());
    *lock(&a_books.0) = (Some("record".into()), Some("aa".into()));
    // B made its own id key before joining: the cluster's wins.
    lock(&b_books.0).1 = Some("bb".into());
    a.tick(1_000);
    link((A, &a), (B, &b));
    assert_eq!(b_store.get().settings.mqtt.host, "broker.lan", "shared");
    assert_eq!(b_store.get().settings.mqtt.ca_file, "", "a path on A only");
    assert_eq!(
        *lock(&b_books.0),
        (Some("record".into()), Some("aa".into()))
    );
    // The password removed on A: removed on B.
    lock(&a_books.0).0 = None;
    for part in &a.tick(2_000) {
        b.receive(A, false, part);
    }
    assert_eq!(lock(&b_books.0).0, None);
    assert_eq!(
        lock(&b_books.0).1.as_deref(),
        Some("aa"),
        "the id key stays"
    );
    assert!(a
        .changes()
        .iter()
        .filter(|c| c.key.contains("mqtt/"))
        .filter(|c| !c.key.starts_with(SETTINGS))
        .all(|c| c.key.starts_with(crate::share::SECRET_PREFIX)));
}

#[test]
fn a_client_holds_only_what_it_needs_and_changes_none_of_the_rest() {
    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";
    let (a_mqtt, b_mqtt) = (MqttBooks::default(), MqttBooks::default());
    let start = |id: &str, mqtt: &MqttBooks| {
        let sharing = Sharing::default();
        let io = Box::new(WithMqtt(Store::default(), mqtt.clone()));
        sharing.start(id, None, io, None);
        sharing
    };
    *lock(&a_mqtt.0) = (Some("the cluster's".into()), Some("aa".into()));
    let a = start(A, &a_mqtt);
    let _ = a.set("members/RC0000000000000A", Some(json!({"name": "DESK"})));
    let _ = a.set("secret/accounts/ann", Some(json!({"hash": "x"})));
    let _ = a.set(IDENTITY, Some(json!("1d")));
    a.tick(share::now_ms());
    // B is a server, so it has it all; then it's made a client.
    let b = start(B, &b_mqtt);
    let me = json!({"name": "LAPTOP"});
    let _ = b.set("members/RC0000000000000B", Some(me));
    link((A, &a), (B, &b));
    assert!(b.get("secret/accounts/ann").is_some());
    assert_eq!(lock(&b_mqtt.0).0.as_deref(), Some("the cluster's"));
    b.act_as_client();
    let me = json!({"name": "LAPTOP", "role": "client"});
    let said = b.set("members/RC0000000000000B", Some(me));
    deliver((B, &b), (A, &a), said);
    b.drop_unreadable();
    assert_eq!(lock(&b_mqtt.0).0, None, "its password file goes too");
    // An id key of its own, made since, is nobody else's.
    lock(&b_mqtt.0).1 = Some("bb".into());
    for _ in 0..3 {
        let parts = b.tick(share::now_ms());
        deliver((B, &b), (A, &a), parts);
        link((A, &a), (B, &b));
    }
    for key in ["secret/accounts/ann", MQTT_PASSWORD, MQTT_ID_KEY] {
        assert!(b.get(key).is_none(), "{key}");
        assert!(a.get(key).is_some(), "{key} stays on the server");
    }
    assert_eq!(a.get(MQTT_ID_KEY), Some(json!("aa")));
    assert_eq!(b.get(IDENTITY), Some(json!("1d")), "its nodes use it");
    // Changed on the server: sent to servers whole, to a client without.
    let parts = a.set("secret/accounts/bob", Some(json!({"hash": "y"})));
    assert!(!parts.is_empty());
    assert!(a.parts_for(B, &parts).is_empty());
    assert_eq!(a.parts_for("RC0000000000000C", &parts).len(), parts.len());
    // The two are in step.
    let greeting = a.greeting(B);
    assert!(b.receive(A, false, &greeting[0]).replies.is_empty());
}

#[test]
fn a_client_without_a_server_keeps_its_own() {
    let mqtt = MqttBooks::default();
    let sharing = Sharing::default();
    let io = Box::new(WithMqtt(Store::default(), mqtt.clone()));
    sharing.start("RC0000000000000B", None, io, None);
    sharing.act_as_client();
    lock(&mqtt.0).0 = Some("its own".into());
    let _ = sharing.set("secret/accounts/ann", Some(json!({"hash": "x"})));
    sharing.drop_unreadable();
    assert!(sharing.get("secret/accounts/ann").is_some());
    assert_eq!(lock(&mqtt.0).0.as_deref(), Some("its own"));
}

#[test]
fn an_adopting_computer_publishes_nothing_until_caught_up() {
    let (b, b_store) = computer("RC0000000000000B", true);
    b_store.edit(|c| c.settings.controllers.rumble = 99);
    assert!(b.tick(1_000).is_empty());
    assert!(b.changes().is_empty());
}

/// Delivers `parts` from `from` to each of `to`, and their replies back.
fn to_all(from: (&str, &Sharing), to: &[(&str, &Sharing)], parts: &[Message]) {
    for other in to {
        deliver(from, *other, parts.to_vec());
    }
}

#[test]
fn per_server_defaults_reach_servers_without_their_own() {
    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";
    let (a, a_store) = computer(A, false);
    let (b, b_store) = computer(B, true);
    b_store.edit(|c| c.settings.network.port = 50001);
    a.tick(1_000);
    link((A, &a), (B, &b));
    // B joined: its own port became its override; the rest match.
    let json = b.per_server_json();
    assert_eq!(json["servers"][B]["network/port"], json!(50001));
    assert_eq!(json["defaults"]["network/port"], json!(47130));
    assert!(json["fields"]
        .as_array()
        .unwrap()
        .contains(&json!("advanced/window_port")));
    assert!(!json["fields"]
        .as_array()
        .unwrap()
        .contains(&json!("advanced/firmware_file")));

    // A new default reaches A, not B (overridden).
    let parts = a
        .set_per_server(None, "network/port", Some(json!(47200)))
        .unwrap();
    to_all((A, &a), &[(B, &b)], &parts);
    assert_eq!(a_store.get().settings.network.port, 47200);
    assert_eq!(b_store.get().settings.network.port, 50001);
    // Cleared from A's window, B's override goes: B takes the default.
    let parts = a.set_per_server(Some(B), "network/port", None).unwrap();
    to_all((A, &a), &[(B, &b)], &parts);
    assert_eq!(b_store.get().settings.network.port, 47200);
    // A default for a field neither overrides reaches both.
    let parts = b
        .set_per_server(None, "advanced/log_detail", Some(json!("detailed")))
        .unwrap();
    to_all((B, &b), &[(A, &a)], &parts);
    assert_eq!(a_store.get().settings.advanced.log_detail, "detailed");
    assert_eq!(b_store.get().settings.advanced.log_detail, "detailed");
    // An edit on A's own settings page is A's override only.
    a_store.edit(|c| c.settings.general.theme = "light".into());
    let parts = a.tick(5_000);
    to_all((A, &a), &[(B, &b)], &parts);
    assert_eq!(
        b.per_server_json()["servers"][A]["general/theme"],
        json!("light")
    );
    assert_ne!(b_store.get().settings.general.theme, "light");

    assert!(
        a.set_per_server(None, "network/port", None).is_err(),
        "default can't be cleared"
    );
    assert!(
        a.set_per_server(None, "network/port", Some(json!("x")))
            .is_err(),
        "wrong kind"
    );
    assert!(
        a.set_per_server(None, "controllers/rumble", Some(json!(1)))
            .is_err(),
        "shared, not per server"
    );
}

#[test]
fn a_server_joining_before_the_defaults_arrive_never_replaces_them() {
    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";
    let (a, a_store) = computer(A, false);
    let (b, b_store) = computer(B, true);
    b_store.edit(|c| c.settings.network.port = 50001);
    a.tick(1_000); // A seeds the defaults
                   // B's first news from A is one later change, without the defaults:
                   // B is caught up by it, and its own value must stay its own.
    a_store.edit(|c| c.settings.controllers.rumble = 1);
    let first = a.tick(2_000);
    deliver((A, &a), (B, &b), first);
    link((A, &a), (B, &b));
    assert_eq!(
        a_store.get().settings.network.port,
        47130,
        "A keeps its own"
    );
    assert_eq!(
        b_store.get().settings.network.port,
        50001,
        "B keeps its own"
    );
    let json = a.per_server_json();
    assert_eq!(json["defaults"]["network/port"], json!(47130));
    assert_eq!(json["servers"][B]["network/port"], json!(50001));
}

#[test]
fn a_joining_server_has_wifi_nodes_as_the_cluster_does() {
    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";
    for (cluster, own) in [(true, false), (false, true)] {
        // The defaults come at once, or after a first change without them.
        for late in [false, true] {
            let (a, a_store) = computer(A, false);
            let (b, b_store) = computer(B, true);
            a_store.edit(|c| c.settings.network.wifi_nodes = cluster);
            b_store.edit(|c| c.settings.network.wifi_nodes = own);
            a.tick(1_000);
            if late {
                a_store.edit(|c| c.settings.controllers.rumble = 1);
                let first = a.tick(2_000);
                deliver((A, &a), (B, &b), first);
            }
            link((A, &a), (B, &b));
            a.tick(3_000);
            b.tick(3_000);
            link((A, &a), (B, &b));
            let on = |store: &Store| store.get().settings.network.wifi_nodes;
            assert_eq!(
                (on(&a_store), on(&b_store)),
                (cluster, cluster),
                "late {late}"
            );
            let servers = &a.per_server_json()["servers"];
            assert!(
                servers[B].get("network/wifi_nodes").is_none(),
                "none of its own"
            );
            // Once in, it can be given its own.
            b_store.edit(|c| c.settings.network.wifi_nodes = own);
            let live = b.tick(4_000);
            deliver((B, &b), (A, &a), live);
            assert_eq!((on(&a_store), on(&b_store)), (cluster, own));
        }
    }
}

#[test]
fn defaults_seeded_at_once_keep_each_servers_value() {
    const A: &str = "RC0000000000000A";
    const B: &str = "RC0000000000000B";
    let (a, a_store) = computer(A, false);
    let (b, b_store) = computer(B, false);
    a_store.edit(|c| c.settings.general.theme = "dark".into());
    b_store.edit(|c| c.settings.general.theme = "light".into());
    a.tick(1_000);
    b.tick(2_000);
    link((A, &a), (B, &b));
    link((A, &a), (B, &b));
    assert_eq!(a_store.get().settings.general.theme, "dark");
    assert_eq!(b_store.get().settings.general.theme, "light");
    assert_eq!(
        a.per_server_json(),
        b.per_server_json(),
        "both see the same"
    );
}

#[test]
fn joining_a_cluster_drops_this_computers_items() {
    let (a, a_store) = computer("RC0000000000000A", false);
    a_store.edit(|c| c.settings.controllers.rumble = 1);
    a.tick(1_000);
    assert!(!a.changes().is_empty());
    a.join_cluster();
    assert!(a.changes().is_empty());
    assert!(a.tick(2_000).is_empty(), "adopting");
}

// =========================================================================
// Joining, restarting and older servers together
// =========================================================================

const A: &str = "RC0000000000000A";
const B: &str = "RC0000000000000B";
const PAD: &str = "AA:AA:AA:AA:AA:AA";
const KEYS: &str = "BB:BB:BB:BB:BB:BB";

/// Everything a server keeps, as its stores hold it, and whether they
/// could be read and written.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<KeptState>>);

#[derive(Default)]
struct KeptState {
    config: Config,
    bonds: serde_json::Map<String, Value>,
    identity: Option<String>,
    mqtt: MqttSecrets,
    unread: Unread,
    file: FileNote,
    full_disk: bool,
    /// How often everything here was read.
    reads: usize,
    /// Whether it can tell that nothing changed, by the settings only.
    marks: bool,
}

impl SettingsIo for Kept {
    fn read(&self) -> Config {
        let mut kept = lock(&self.0);
        kept.reads += 1;
        kept.config.clone()
    }
    fn write(&self, base: &Config, next: Config) -> bool {
        let mut kept = lock(&self.0);
        if !kept.full_disk {
            kept.config = keep_edits_since(base, &kept.config, next);
        }
        !kept.full_disk
    }
    fn unread(&self) -> Unread {
        lock(&self.0).unread
    }
    fn file(&self) -> Arc<FileNote> {
        Arc::new(lock(&self.0).file.clone())
    }
    fn marks(&self) -> Option<Marks> {
        let kept = lock(&self.0);
        kept.marks.then(|| Marks {
            config: kept.config.clone(),
            bonds: 0,
            identity: None,
            files: Vec::new(),
        })
    }
    fn read_bonds(&self) -> Value {
        Value::Object(lock(&self.0).bonds.clone())
    }
    fn bond(&self, address: &str, bond: Option<&Value>) -> bool {
        let bonds = &mut lock(&self.0).bonds;
        match bond {
            Some(bond) => bonds.insert(address.into(), bond.clone()),
            None => bonds.remove(address),
        };
        true
    }
    fn read_identity(&self) -> Option<String> {
        lock(&self.0).identity.clone()
    }
    fn identity(&self, identity: &str) {
        lock(&self.0).identity = Some(identity.into());
    }
    fn read_mqtt(&self) -> MqttSecrets {
        lock(&self.0).mqtt.clone()
    }
    fn mqtt(&self, password: Option<Option<&str>>, id_key: Option<&str>) -> bool {
        let mqtt = &mut lock(&self.0).mqtt;
        if let Some(password) = password {
            mqtt.password = password.map(|p| p.to_owned().into());
        }
        if let Some(key) = id_key {
            mqtt.id_key = Some(key.to_owned().into());
        }
        true
    }
}

/// The note of `config`'s file as written by a version without `unknown`
/// fields and sections.
fn from_another_version(config: &Config, unknown: &[&str]) -> FileNote {
    let fields = share::flatten("", &serde_json::to_value(config).unwrap());
    let known = |key: &String| !unknown.iter().any(|u| key.starts_with(u));
    FileNote {
        has: Some(fields.into_keys().filter(known).collect()),
        refused: Vec::new(),
    }
}

impl Kept {
    fn edit(&self, f: impl FnOnce(&mut KeptState)) {
        f(&mut lock(&self.0));
    }
    fn rumble(&self) -> u8 {
        lock(&self.0).config.settings.controllers.rumble
    }
    fn has_bond(&self, address: &str) -> bool {
        lock(&self.0).bonds.contains_key(address)
    }
    fn id(&self) -> Option<String> {
        lock(&self.0).identity.clone()
    }
}

fn server(id: &str, kept: &Kept, files: Option<&Path>, if_lost: Option<Adopting>) -> Sharing {
    let sharing = Sharing::default();
    let files = files.map(|dir| (dir.join("data"), dir.join("secrets")));
    sharing.start(id, files, Box::new(kept.clone()), if_lost);
    sharing
}

fn temporary_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("blueteeth-sharing-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Ticks both and links them until neither has more to say.
fn settle(a: (&str, &Sharing), b: (&str, &Sharing)) {
    for _ in 0..3 {
        let parts = a.1.tick(share::now_ms());
        deliver(a, b, parts);
        let parts = b.1.tick(share::now_ms());
        deliver(b, a, parts);
        link(a, b);
    }
    assert!(a.1.tick(share::now_ms()).is_empty(), "{} is quiet", a.0);
    assert!(b.1.tick(share::now_ms()).is_empty(), "{} is quiet", b.0);
}

fn bond(record: &str) -> Value {
    json!({"record": record, "name": "pad"})
}

#[test]
fn a_change_that_comes_before_the_rest_of_the_table_doesnt_end_joining() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    a_kept.edit(|k| {
        k.config.settings.controllers.rumble = 30;
        k.identity = Some("1d".into());
    });
    b_kept.edit(|k| {
        k.config.settings.controllers.rumble = 80;
        k.identity = Some("2e".into());
        k.mqtt.id_key = Some("bb".to_owned().into());
    });
    let a = server(A, &a_kept, None, None);
    let b = server(B, &b_kept, None, None);
    a.tick(1_000);
    b.tick(1_000);
    b.join_cluster();
    // A node seen for the first time and a setting changed, sent before B
    // has asked for anything.
    let mut live = a.set("nodes/2307530000006681", Some(json!({"since": 1})));
    a_kept.edit(|k| k.config.settings.controllers.deadzone = 5);
    live.extend(a.tick(share::now_ms()));
    deliver((A, &a), (B, &b), live);
    assert!(b.adopting());
    assert!(b.tick(share::now_ms()).is_empty());
    assert_eq!(b_kept.rumble(), 80, "nothing applied from part of a table");
    settle((A, &a), (B, &b));
    assert!(!b.adopting());
    assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 30));
    assert_eq!(a_kept.id().as_deref(), Some("1d"));
    assert_eq!(b_kept.id().as_deref(), Some("1d"));
    assert_eq!(a.changes(), b.changes());
}

#[test]
fn a_restart_before_catching_up_still_joins() {
    let dir = temporary_dir("join");
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    a_kept.edit(|k| k.config.settings.controllers.rumble = 30);
    b_kept.edit(|k| k.config.settings.controllers.rumble = 80);
    let a = server(A, &a_kept, None, None);
    a.tick(1_000);
    let b = server(B, &b_kept, Some(&dir), None);
    b.tick(1_000);
    b.join_cluster();
    let b = server(B, &b_kept, Some(&dir), Some(Adopting::Recover));
    assert!(b.tick(share::now_ms()).is_empty());
    settle((A, &a), (B, &b));
    assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 30));
    // Caught up: the next start goes on from the saved table.
    let b = server(B, &b_kept, Some(&dir), Some(Adopting::Recover));
    assert!(!b.adopting());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_of_a_cluster_without_its_table_takes_the_clusters() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    a_kept.edit(|k| {
        k.bonds.insert(PAD.into(), bond("a1"));
        k.bonds.insert(KEYS.into(), bond("b1"));
        k.identity = Some("1d".into());
        k.mqtt.password = Some("record".to_owned().into());
    });
    let a = server(A, &a_kept, None, None);
    a.tick(1_000);
    let b = server(B, &b_kept, None, Some(Adopting::Join));
    settle((A, &a), (B, &b));
    assert!(b_kept.has_bond(PAD) && b_kept.has_bond(KEYS));
    // B is off. On A a setting changes, a pairing and the password go, and
    // B's own window port is set.
    a_kept.edit(|k| {
        k.config.settings.controllers.rumble = 40;
        k.bonds.remove(PAD);
        k.mqtt.password = None;
    });
    a.tick(share::now_ms());
    a.set_per_server(Some(B), "network/port", Some(json!(50_001)))
        .unwrap();
    // B is back with nothing but its own files, as last left.
    let b = server(B, &b_kept, None, Some(Adopting::Recover));
    assert!(b.tick(share::now_ms()).is_empty(), "nothing of its own yet");
    settle((A, &a), (B, &b));
    for kept in [&a_kept, &b_kept] {
        assert_eq!(kept.rumble(), 40);
        assert!(!kept.has_bond(PAD), "a forgotten pairing stays forgotten");
        assert!(kept.has_bond(KEYS));
        assert!(kept.read_mqtt().password.is_none());
    }
    assert_eq!(b_kept.read().settings.network.port, 50_001);
    assert_eq!(a.changes(), b.changes());
}

#[test]
fn two_servers_that_both_lost_their_tables_start_again_from_one() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    a_kept.edit(|k| k.config.settings.controllers.rumble = 30);
    b_kept.edit(|k| k.config.settings.controllers.rumble = 80);
    let a = server(A, &a_kept, None, Some(Adopting::Recover));
    let b = server(B, &b_kept, None, Some(Adopting::Recover));
    settle((A, &a), (B, &b));
    assert!(!a.adopting() && !b.adopting());
    assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 30));
    assert_eq!(a.changes(), b.changes());
}

#[test]
fn a_server_left_alone_goes_on_with_its_own() {
    let kept = Kept::default();
    kept.edit(|k| k.config.settings.controllers.rumble = 80);
    let a = server(A, &kept, None, Some(Adopting::Recover));
    assert!(a.tick(1_000).is_empty());
    a.stop_adopting();
    assert!(!a.tick(2_000).is_empty());
    assert_eq!(kept.rumble(), 80);
}

#[test]
fn what_cant_be_read_at_the_start_is_restored_and_never_shared() {
    let dir = temporary_dir("unread");
    let kept = Kept::default();
    kept.edit(|k| {
        k.config.settings.controllers.rumble = 30;
        k.config.settings.network.port = 50_001;
        k.config.devices.insert(PAD.into(), device("pad", "this"));
        k.bonds.insert(PAD.into(), bond("a1"));
        k.mqtt.password = Some("record".to_owned().into());
    });
    let before = kept.read();
    let a = server(A, &kept, Some(&dir), None);
    a.tick(share::now_ms());
    let shared = a.changes();
    // Started again with defaults in place of every file.
    let lost = Kept::default();
    lost.edit(|k| {
        k.unread = Unread {
            settings: true,
            bonds: true,
            mqtt_password: true,
        }
    });
    let a = server(A, &lost, Some(&dir), None);
    assert!(a.tick(share::now_ms()).is_empty());
    assert_eq!(lost.read(), before);
    assert!(lost.has_bond(PAD));
    assert!(lost.read_mqtt() == kept.read_mqtt());
    assert!(a.tick(share::now_ms()).is_empty());
    assert_eq!(a.changes(), shared);
    // Edits made from now on are shared as ever.
    lost.edit(|k| {
        k.bonds.remove(PAD);
    });
    assert!(!a.tick(share::now_ms()).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rooms_missing_from_an_older_versions_file_are_taken_not_removed() {
    let dir = temporary_dir("rooms");
    let kept = Kept::default();
    kept.edit(|k| {
        k.config.rooms_made = true;
        let den = json!({"0000000a": {"name": "Den"}});
        k.config.rooms = serde_json::from_value(den).unwrap();
        k.config.set_node_name("N1", Some("Shelf"));
        k.config.set_node_room("N1", Some("0000000a"));
        k.config.server_rooms.insert(A.into(), "0000000a".into());
    });
    let with_rooms = kept.read();
    let a = server(A, &kept, Some(&dir), None);
    a.tick(share::now_ms());
    let shared = a.changes();
    // The file as a version without rooms writes it.
    kept.edit(|k| {
        k.config = Config::default();
        k.config.set_node_name("N1", Some("Shelf"));
        k.file = from_another_version(&k.config, &[]);
    });
    let a = server(A, &kept, Some(&dir), None);
    assert!(a.tick(share::now_ms()).is_empty());
    assert_eq!(kept.read(), with_rooms);
    assert!(a.tick(share::now_ms()).is_empty());
    assert_eq!(a.changes(), shared);
    // Removed by the owner from now on: removed everywhere.
    kept.edit(|k| k.config.rooms.clear());
    assert!(!a.tick(share::now_ms()).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_update_from_0_8_0_takes_what_its_file_cant_have() {
    let dir = temporary_dir("from-0-8");
    let kept = Kept::default();
    let automation = json!({"name": "Night", "when": [{"kind": "time", "value": "22:00"}],
                                "do": [{"kind": "notify", "value": "Bed"}]});
    kept.edit(|k| {
        let c = &mut k.config;
        c.patch_button_profile("0000000b", &json!({"name": "Swap", "buttons": {"A": "B"}}))
            .unwrap();
        c.patch_automation("0000000c", &automation).unwrap();
        c.devices.insert(PAD.into(), device("pad", "this"));
        let pad = json!({"buttons": "0000000b", "player_on": {A: "2"}});
        c.patch_device(PAD, &pad).unwrap();
        c.settings.quick_popup.corner = "bottom".into();
    });
    let whole = kept.read();
    let a = server(A, &kept, Some(&dir), None);
    a.tick(share::now_ms());
    let shared = a.changes();
    // As 0.8.0 writes it, with a setting changed while it was off.
    kept.edit(|k| {
        k.config = Config::default();
        k.config.devices.insert(PAD.into(), device("pad", "this"));
        k.config.settings.controllers.rumble = 40;
        k.file = from_another_version(&k.config, &["quick_popup"]);
    });
    let a = server(A, &kept, Some(&dir), None);
    assert_eq!(a.tick(share::now_ms()).len(), 1, "the rumble alone");
    let mut wanted = whole;
    wanted.settings.controllers.rumble = 40;
    assert_eq!(kept.read(), wanted);
    assert!(a.tick(share::now_ms()).is_empty());
    assert_eq!(a.changes().len(), shared.len());

    // Once updated, what goes is removed everywhere, also while it's off.
    kept.edit(|k| {
        k.config.automations.clear();
        k.file = FileNote::default();
    });
    let a = server(A, &kept, Some(&dir), None);
    assert!(!a.tick(share::now_ms()).is_empty());
    assert!(a.under(&format!("{SETTINGS}automations/")).is_empty());
    assert!(!a.under(&format!("{SETTINGS}button_profiles/")).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn console_presets_missing_from_an_older_versions_file_are_taken_not_removed() {
    let dir = temporary_dir("console-presets");
    let kept = Kept::default();
    kept.edit(|k| {
        let c = &mut k.config;
        c.rooms_made = true;
        c.patch_console_preset("switch2", &json!({"controllers": 2}))
            .unwrap();
        c.set_node_console("N1", "ps3");
        c.patch_console_own("N2", Some(&json!({"faces": "label"})))
            .unwrap();
        c.patch_node_look("N1", &json!({"icon": "sofa"})).unwrap();
        let stops = json!([{"at": 0, "color": "#ff0000"}, {"at": 100, "color": "#0000ff"}]);
        let gradient = json!({"angle": 90, "stops": stops});
        c.patch_device(PAD, &json!({ "gradient": gradient }))
            .unwrap();
    });
    let with_presets = kept.read();
    let a = server(A, &kept, Some(&dir), None);
    a.tick(share::now_ms());
    let shared = a.changes();
    // The file as a version without them writes it.
    kept.edit(|k| {
        k.config.console_presets.clear();
        k.config.console_nodes.clear();
        k.config.console_own.clear();
        k.config.node_looks.clear();
        k.config.gradients.clear();
        k.file = from_another_version(&k.config, &[]);
    });
    let a = server(A, &kept, Some(&dir), None);
    assert!(a.tick(share::now_ms()).is_empty());
    assert_eq!(kept.read(), with_presets);
    assert_eq!(a.changes(), shared);
    // The file as 0.9.7 writes it.
    kept.edit(|k| {
        k.config.console_own.clear();
        k.config.node_looks.clear();
        k.config.gradients.clear();
        k.file = from_another_version(&k.config, &[]);
    });
    let a = server(A, &kept, Some(&dir), None);
    assert!(a.tick(share::now_ms()).is_empty());
    assert_eq!(kept.read(), with_presets);
    // Put back by the owner from now on: put back everywhere.
    kept.edit(|k| k.config.reset_console_preset("switch2"));
    assert!(!a.tick(share::now_ms()).is_empty());
    assert!(a.under(&format!("{SETTINGS}console_presets/")).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_an_older_versions_file_cant_have_is_no_edit_but_a_reset_is() {
    let dir = temporary_dir("older-file");
    let kept = Kept::default();
    kept.edit(|k| {
        let c = &mut k.config;
        c.settings.network.rebalance = true;
        c.settings.network.quiet_wifi = true;
        c.settings.controllers.rumble = 30;
        let colours = json!({"controllers": {"player_colours": {"2": "#ff0000"}}});
        c.patch_settings(&colours).unwrap();
        c.devices.insert(PAD.into(), device("pad", "this"));
        c.patch_device(PAD, &json!({"touchpad": "stick"})).unwrap();
    });
    let whole = kept.read();
    server(A, &kept, Some(&dir), None).tick(share::now_ms());
    // As the older version has it, the rumble changed by hand since.
    let old = |k: &mut KeptState| {
        k.config = Config::default();
        k.config.settings.controllers.rumble = 40;
        k.config.devices.insert(PAD.into(), device("pad", "this"));
    };
    let unknown = ["network/rebalance", "network/quiet_wifi"];
    kept.edit(|k| {
        old(k);
        k.file = from_another_version(&k.config, &unknown);
    });
    let a = server(A, &kept, Some(&dir), None);
    assert_eq!(a.tick(share::now_ms()).len(), 1);
    let mut wanted = whole;
    wanted.settings.controllers.rumble = 40;
    assert_eq!(kept.read(), wanted);
    assert!(a.tick(share::now_ms()).is_empty());

    // This version's own file: what isn't set there was reset.
    kept.edit(|k| {
        old(k);
        k.file = FileNote::default();
    });
    let reset = kept.read();
    let a = server(A, &kept, Some(&dir), None);
    assert!(!a.tick(share::now_ms()).is_empty());
    assert_eq!(kept.read(), reset);
    assert_eq!(a.get("settings/network/rebalance"), Some(json!(false)));
    assert!(a.under("settings/controllers/player_colours/").is_empty());
    assert_eq!(
        a.get(&format!("settings/devices/{PAD}/touchpad")),
        None,
        "removed"
    );

    // Nothing in the table to take (a server on its own, updated): its own.
    let alone = Kept::default();
    alone.edit(|k| k.file = from_another_version(&k.config, &unknown));
    let b = server(B, &alone, None, None);
    b.tick(share::now_ms());
    assert_eq!(b.get("settings/network/rebalance"), Some(json!(false)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cleared_player_colour_is_cleared_on_the_others() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    let a = server(A, &a_kept, None, None);
    let b = server(B, &b_kept, None, joining(true));
    let colours = json!({"controllers": {"player_colours": {"2": "#ff0000"}}});
    a_kept.edit(|k| {
        k.config.patch_settings(&colours).unwrap();
    });
    settle((A, &a), (B, &b));
    assert_eq!(
        b_kept.read().settings.controllers.player_colours["2"],
        "#ff0000"
    );
    a_kept.edit(|k| k.config.settings.controllers.player_colours.clear());
    settle((A, &a), (B, &b));
    assert!(b_kept.read().settings.controllers.player_colours.is_empty());
}

#[test]
fn a_per_server_value_out_of_range_or_in_the_way_is_refused_and_never_applied() {
    let (a, store) = computer(A, false);
    a.tick(share::now_ms());
    let node_port = Config::default().settings.network.port;
    for (path, value) in [
        ("general/theme", json!("sepia")),
        ("advanced/window_port", json!(node_port)),
        ("advanced/window_port", json!("none")),
    ] {
        for server in [None, Some(A), Some(B)] {
            let set = a.set_per_server(server, path, Some(value.clone()));
            assert!(set.is_err(), "{path} {server:?}");
        }
    }
    // Beside that server's own other values.
    a.set_per_server(Some(B), "network/port", Some(json!(50_000)))
        .unwrap();
    let set = a.set_per_server(Some(B), "advanced/window_port", Some(json!(node_port)));
    assert!(set.is_ok(), "free there");
    // From a server that didn't check: only that one is left out.
    a.set(&per_server_key(A, "general/theme"), Some(json!("sepia")));
    a.set_per_server(Some(A), "advanced/keep_logs_days", Some(json!(3)))
        .unwrap();
    let config = store.read();
    config.check().unwrap();
    assert_eq!(config.settings.general.theme, "dark");
    assert_eq!(config.settings.advanced.keep_logs_days, 3);
}

#[test]
fn an_edit_to_the_settings_file_while_the_service_was_off_is_shared() {
    let dir = temporary_dir("edited");
    let kept = Kept::default();
    kept.edit(|k| {
        k.config.devices.insert(PAD.into(), device("pad", "this"));
    });
    server(A, &kept, Some(&dir), None).tick(share::now_ms());
    kept.edit(|k| {
        k.config.settings.controllers.rumble = 30;
        k.config.devices.clear();
    });
    let a = server(A, &kept, Some(&dir), None);
    a.tick(share::now_ms());
    assert_eq!(a.get("settings/controllers/rumble"), Some(json!(30)));
    assert!(a.under("settings/devices/").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_change_that_cant_be_saved_here_isnt_undone_elsewhere() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    let a = server(A, &a_kept, None, None);
    a.tick(1_000);
    let b = server(B, &b_kept, None, Some(Adopting::Join));
    settle((A, &a), (B, &b));
    b_kept.edit(|k| k.full_disk = true);
    a_kept.edit(|k| k.config.settings.controllers.rumble = 30);
    settle((A, &a), (B, &b));
    assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 100));
    assert_eq!(b.get("settings/controllers/rumble"), Some(json!(30)));
    // Room again: applied with the next change.
    b_kept.edit(|k| k.full_disk = false);
    a_kept.edit(|k| k.config.settings.controllers.deadzone = 5);
    settle((A, &a), (B, &b));
    assert_eq!(b_kept.rumble(), 30);
}

#[test]
fn a_change_that_couldnt_be_saved_is_still_taken_after_a_restart() {
    let dir = temporary_dir("unapplied");
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    let a = server(A, &a_kept, None, None);
    a.tick(1_000);
    let b = server(B, &b_kept, Some(&dir), Some(Adopting::Join));
    settle((A, &a), (B, &b));
    b_kept.edit(|k| k.full_disk = true);
    a_kept.edit(|k| k.config.settings.controllers.rumble = 30);
    settle((A, &a), (B, &b));
    assert_eq!(b_kept.rumble(), 100);
    drop(b);
    // The old value in its file is no edit.
    let b = server(B, &b_kept, Some(&dir), None);
    settle((A, &a), (B, &b));
    assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 100));
    b_kept.edit(|k| k.full_disk = false);
    b.tick(share::now_ms() + LOOK_EVERY_MS);
    assert_eq!((a_kept.rumble(), b_kept.rumble()), (30, 30));
    // From then on what differs is an edit again, also after a restart.
    b.tick(share::now_ms() + LOOK_EVERY_MS * 2);
    drop(b);
    b_kept.edit(|k| k.config.settings.controllers.rumble = 50);
    let b = server(B, &b_kept, Some(&dir), None);
    settle((A, &a), (B, &b));
    assert_eq!((a_kept.rumble(), b_kept.rumble()), (50, 50));
    let _ = std::fs::remove_dir_all(dir);
}

/// A server on a released version: it stamps its own identity over
/// whatever is there, deletes settings it doesn't know, gives null for a
/// name that isn't set, and can't apply settings with a field it doesn't
/// know.
struct Older {
    table: Table,
    clock: Clock,
    session: Session,
    settings: Fields,
    identity: String,
}

impl Older {
    fn stamp(&mut self, key: &str, value: Option<Value>) -> Change {
        let change = Change {
            key: key.into(),
            item: share::Item {
                value,
                stamp: self.clock.stamp(share::now_ms()),
            },
        };
        self.table.apply(&change, &mut self.clock);
        change
    }

    fn tick(&mut self) -> Vec<Message> {
        let mut wanted = self.settings.clone();
        wanted.insert(OLD_IDENTITY.into(), json!(self.identity));
        let mut changes = Vec::new();
        for (key, value) in &wanted {
            if self.table.get(key) != Some(value) {
                changes.push(self.stamp(key, Some(value.clone())));
            }
        }
        let unknown: Vec<String> = self
            .table
            .live_under(SETTINGS)
            .map(|(key, _)| format!("{SETTINGS}{key}"))
            .filter(|key| !wanted.contains_key(key))
            .collect();
        for key in unknown {
            changes.push(self.stamp(&key, None));
        }
        if changes.is_empty() {
            return Vec::new();
        }
        as_parts(&Share::Changes(changes))
    }

    fn receive(&mut self, parts: &[Message]) -> Vec<Message> {
        let mut out = Vec::new();
        for part in parts {
            let reply = self
                .session
                .receive(part, &mut self.table, &mut self.clock)
                .unwrap();
            out.extend(
                reply
                    .into_iter()
                    .flat_map(|r| r.send)
                    .flat_map(|m| as_parts(&m)),
            );
        }
        out
    }

    /// Exchanges `parts` with `new`, and the answers, until quiet.
    fn exchange(&mut self, new: &Sharing, parts: Vec<Message>) {
        let mut to_new = parts;
        for _ in 0..8 {
            let mut back = Vec::new();
            for part in &to_new {
                back.extend(new.receive(B, false, part).replies);
            }
            to_new = self.receive(&back);
        }
    }

    fn link(&mut self, new: &Sharing) {
        let greeting = as_parts(&Session::greeting(&self.table, false));
        self.exchange(new, greeting);
        let answers = self.receive(&new.greeting(B));
        self.exchange(new, answers);
    }
}

fn older(identity: &str) -> Older {
    let mut settings = share::flatten(SETTINGS, &to_shared(&Config::default(), B));
    settings.remove("settings/roaming/wired_mice");
    Older {
        table: Table::new(),
        clock: Clock::new(B),
        session: Session::new(false),
        settings,
        identity: identity.into(),
    }
}

#[test]
fn an_older_server_never_replaces_the_identity_or_undoes_what_it_doesnt_know() {
    let kept = Kept::default();
    kept.edit(|k| {
        k.identity = Some("1d".into());
        k.config.settings.roaming.wired_mice = true;
        k.config
            .devices
            .insert(PAD.into(), DeviceSettings::default());
    });
    let a = server(A, &kept, None, None);
    a.tick(share::now_ms());
    let mut b = older("2e");
    b.link(&a);
    let mut quiet = 0;
    for _ in 0..6 {
        let parts = b.tick();
        b.exchange(&a, parts);
        let parts = a.tick(share::now_ms());
        quiet = if parts.is_empty() { quiet + 1 } else { 0 };
        let answers = b.receive(&parts);
        b.exchange(&a, answers);
        b.link(&a);
    }
    assert!(quiet >= 3, "the two don't answer each other for ever");
    assert_eq!(a.get(OLD_IDENTITY), Some(json!("2e")), "the older one's");
    assert_eq!(a.get(IDENTITY), Some(json!("1d")));
    assert_eq!(b.table.get(IDENTITY), Some(&json!("1d")), "kept for later");
    assert_eq!(kept.id().as_deref(), Some("1d"));
    assert!(kept.read().settings.roaming.wired_mice);
    // Updated, it goes on from its table and takes the cluster's.
    let b_kept = Kept::default();
    b_kept.edit(|k| k.identity = Some("2e".into()));
    let dir = temporary_dir("updated");
    b.table
        .save(
            &dir.join("data"),
            &dir.join("secrets"),
            None,
            &mut share::Written::default(),
        )
        .unwrap();
    let b = server(B, &b_kept, Some(&dir), Some(Adopting::Recover));
    settle((A, &a), (B, &b));
    assert_eq!(b_kept.id().as_deref(), Some("1d"));
    assert_eq!(kept.id().as_deref(), Some("1d"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_joining_older_ones_takes_their_identity() {
    let kept = Kept::default();
    kept.edit(|k| k.identity = Some("1d".into()));
    let a = server(A, &kept, None, None);
    a.tick(share::now_ms());
    a.join_cluster();
    let mut b = older("2e");
    b.tick();
    b.link(&a);
    assert!(!a.adopting());
    a.tick(share::now_ms());
    assert_eq!(kept.id().as_deref(), Some("2e"));
    assert_eq!(a.get(IDENTITY), Some(json!("2e")));
}

#[test]
fn two_servers_with_an_identity_each_settle_on_one() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    a_kept.edit(|k| k.identity = Some("1d".into()));
    b_kept.edit(|k| k.identity = Some("2e".into()));
    let a = server(A, &a_kept, None, None);
    let b = server(B, &b_kept, None, None);
    a.tick(1_000);
    b.tick(2_000);
    settle((A, &a), (B, &b));
    assert!(a_kept.id().is_some());
    assert_eq!(a_kept.id(), b_kept.id());
}

#[test]
fn a_device_without_a_name_is_shared_once() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    let a = server(A, &a_kept, None, None);
    a.tick(1_000);
    let b = server(B, &b_kept, None, Some(Adopting::Join));
    settle((A, &a), (B, &b));
    a_kept.edit(|k| {
        let unnamed = DeviceSettings {
            computer: B.into(),
            ..DeviceSettings::default()
        };
        k.config.devices.insert(PAD.into(), unnamed);
    });
    settle((A, &a), (B, &b));
    assert_eq!(b_kept.read().devices[PAD].computer, "this");
    // A name given and taken away again reaches the other.
    a_kept.edit(|k| k.config.devices.get_mut(PAD).unwrap().name = Some("pad".into()));
    settle((A, &a), (B, &b));
    assert_eq!(b_kept.read().devices[PAD].name.as_deref(), Some("pad"));
    a_kept.edit(|k| k.config.devices.get_mut(PAD).unwrap().name = None);
    settle((A, &a), (B, &b));
    assert_eq!(b_kept.read().devices[PAD].name, None);
}

#[test]
fn a_message_in_many_parts_reads_whats_here_once() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    a_kept.edit(|k| {
        for n in 0..40u8 {
            let address = format!("28:CD:C1:00:00:{n:02X}");
            k.config.devices.insert(address, device("pad", "this"));
        }
    });
    let a = server(A, &a_kept, None, None);
    a.tick(1_000);
    let b = server(B, &b_kept, None, Some(Adopting::Join));
    let ask = a.receive(B, true, &b.greeting(A)[0]).replies;
    assert!(ask.len() > 5, "{} parts", ask.len());
    let before = lock(&b_kept.0).reads;
    let fetch: Vec<Message> = ask
        .iter()
        .flat_map(|part| b.receive(A, true, part).replies)
        .collect();
    assert!(!fetch.is_empty(), "answered once whole");
    assert_eq!(lock(&b_kept.0).reads, before + 1);
}

#[test]
fn a_tick_reads_whats_here_only_when_it_changed_or_now_and_then() {
    let kept = Kept::default();
    kept.edit(|k| k.marks = true);
    let a = server(A, &kept, None, None);
    let now = share::now_ms();
    let reads = || lock(&kept.0).reads;
    a.tick(now);
    let first = reads();
    for n in 1..10 {
        assert!(a.tick(now + n * 1_000).is_empty());
    }
    assert_eq!(reads(), first, "nothing changed");
    kept.edit(|k| k.config.settings.controllers.rumble = 30);
    assert!(!a.tick(now + 10_000).is_empty(), "an edit is seen at once");
    assert_eq!(reads(), first + 1);
    // One the marks don't show is seen with the next look.
    kept.edit(|k| {
        k.bonds.insert(PAD.into(), bond("a1"));
    });
    assert!(a.tick(now + 11_000).is_empty());
    assert!(!a.tick(now + 10_000 + LOOK_EVERY_MS).is_empty());
    assert!(a.get(&format!("{BONDS}{PAD}/record")).is_some());
    // The clock put back a day doesn't stop the looks.
    let before = reads();
    a.tick(now - 24 * 60 * 60 * 1000);
    assert_eq!(reads(), before + 1);
}

#[test]
fn what_joining_leaves_to_share_is_shared_though_nothing_changed_here() {
    let (a_kept, b_kept) = (Kept::default(), Kept::default());
    b_kept.edit(|k| {
        k.marks = true;
        k.bonds.insert(PAD.into(), bond("b1"));
    });
    let a = server(A, &a_kept, None, None);
    a.tick(1_000);
    let b = server(B, &b_kept, None, None);
    b.tick(share::now_ms());
    b.join_cluster();
    settle((A, &a), (B, &b));
    assert!(a_kept.has_bond(PAD), "its own pairing");
}

#[test]
fn settings_from_a_newer_version_are_applied_but_for_what_isnt_known() {
    let mut doc = to_shared(&Config::default(), A);
    put(&mut doc, "controllers/rumble", json!(30));
    put(&mut doc, "controllers/from_a_newer_version", json!(true));
    put(&mut doc, "players/slots", json!("many"));
    let mut current = Config::default();
    current.settings.players.slots = 8;
    let next = from_shared(&doc, &current, B).unwrap();
    assert_eq!(next.settings.controllers.rumble, 30);
    assert_eq!(next.settings.players.slots, 8, "as it was here");
}

#[test]
fn a_field_that_isnt_known_leaves_those_that_need_each_other() {
    let mut doc = to_shared(&Config::default(), A);
    put(&mut doc, "access/oidc/on", json!(true));
    put(&mut doc, "access/oidc/issuer", json!("https://example.com"));
    put(&mut doc, "access/oidc/client_id", json!("blueteeth"));
    put(&mut doc, "access/from_a_newer_version", json!(true));
    put(&mut doc, "controllers/rumble", json!(200));
    let next = from_shared(&doc, &Config::default(), B).unwrap();
    assert!(next.settings.access.oidc.on);
    assert_eq!(next.settings.access.oidc.client_id, "blueteeth");
    assert_eq!(
        next.settings.controllers.rumble,
        Config::default().settings.controllers.rumble
    );
}

#[test]
fn a_choice_from_a_newer_version_cant_spoil_the_settings_file() {
    const PAD: &str = "28:CD:C1:00:00:A1";
    let mut config = Config::default();
    config
        .patch_device(PAD, &json!({"name": "Den pad"}))
        .unwrap();
    let mut doc = to_shared(&config, A);
    put(&mut doc, "controllers/rumble", json!(30));
    put(&mut doc, "general/theme", json!("sepia"));
    doc["devices"][PAD]["computer"] = json!("somewhere new");
    let next = from_shared(&doc, &Config::default(), B).unwrap();
    next.check().unwrap();
    assert_eq!(next.settings.controllers.rumble, 30);
    assert_eq!(next.device(PAD).name.as_deref(), Some("Den pad"));
    assert_eq!(
        next.device(PAD).computer,
        Config::default().device(PAD).computer
    );
}
