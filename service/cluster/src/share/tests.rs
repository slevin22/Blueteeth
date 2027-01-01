use super::*;

impl Session {
    /// A part joined, and the message answered once it's whole.
    pub(crate) fn receive(
        &mut self,
        part: &Message,
        table: &mut Table,
        clock: &mut Clock,
    ) -> Result<Option<Reply>, ShareError> {
        let message = self.join(part)?;
        Ok(message.map(|message| self.answer(message, table, clock)))
    }
}
use serde_json::json;

fn stamp(ms: u64, counter: u32, server: &str) -> Stamp {
    Stamp {
        ms,
        counter,
        server: server.into(),
    }
}

fn change(key: &str, value: Option<Value>, s: Stamp) -> Change {
    Change {
        key: key.into(),
        item: Item { value, stamp: s },
    }
}

#[test]
fn stamps_order_by_time_then_counter_then_server() {
    assert!(stamp(1, 9, "z") < stamp(2, 0, "a"));
    assert!(stamp(2, 0, "z") < stamp(2, 1, "a"));
    assert!(stamp(2, 1, "a") < stamp(2, 1, "b"));
}

#[test]
fn the_clock_never_goes_back_and_passes_what_it_sees() {
    let mut clock = Clock::new("A");
    let first = clock.stamp(100);
    let same_ms = clock.stamp(100);
    let wall_went_back = clock.stamp(50);
    assert!(first < same_ms && same_ms < wall_went_back);
    // A slow clock still sorts after a change it has seen.
    clock.observe(&stamp(5_000, 3, "B"));
    let after = clock.stamp(200);
    assert!(after > stamp(5_000, 3, "B"), "{after:?}");
    assert_eq!(after.server, "A");
}

#[test]
fn the_higher_stamp_wins_in_any_order() {
    let a = change("general/theme", Some(json!("dark")), stamp(10, 0, "A"));
    let b = change("general/theme", Some(json!("light")), stamp(10, 0, "B"));
    for order in [[&a, &b], [&b, &a]] {
        let mut table = Table::new();
        let mut clock = Clock::new("C");
        for c in order {
            table.apply(c, &mut clock);
        }
        assert_eq!(table.get("general/theme"), Some(&json!("light")));
    }
    let mut table = Table::new();
    let mut clock = Clock::new("C");
    assert_eq!(table.apply(&b, &mut clock), Applied::Taken);
    assert_eq!(table.apply(&b, &mut clock), Applied::Stale, "duplicate");
    assert_eq!(table.apply(&a, &mut clock), Applied::Stale, "older");
}

#[test]
fn a_change_made_after_seeing_another_wins_even_with_a_slow_clock() {
    let mut fast = Table::new();
    let mut fast_clock = Clock::new("A");
    let first = fast.set("x", json!(1), &mut fast_clock, 1_000_000).unwrap();
    let mut slow = Table::new();
    let mut slow_clock = Clock::new("B");
    slow.apply(&first, &mut slow_clock);
    let second = slow.set("x", json!(2), &mut slow_clock, 10).unwrap();
    assert_eq!(fast.apply(&second, &mut fast_clock), Applied::Taken);
    assert_eq!(fast.get("x"), Some(&json!(2)));
}

#[test]
fn setting_the_same_value_or_deleting_nothing_makes_no_change() {
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    assert!(table.set("x", json!(1), &mut clock, 5).is_some());
    assert!(table.set("x", json!(1), &mut clock, 6).is_none());
    assert!(table.delete("y", &mut clock, 7).is_none());
}

#[test]
fn deleted_markers_keep_items_deleted_then_go_after_90_days() {
    let mut a = Table::new();
    let mut a_clock = Clock::new("A");
    let set = a
        .set("devices/X/name", json!("pad"), &mut a_clock, 1_000)
        .unwrap();
    let gone = a.delete("devices/X/name", &mut a_clock, 2_000).unwrap();
    // A server that was off still has the old value: it doesn't come back.
    let mut b = Table::new();
    let mut b_clock = Clock::new("B");
    b.apply(&set, &mut b_clock);
    b.apply(&gone, &mut b_clock);
    assert_eq!(b.get("devices/X/name"), None);
    assert_eq!(b.apply(&set, &mut b_clock), Applied::Stale);
    assert_eq!(a.prune(2_000 + MARKER_LIFETIME_MS - 1, u64::MAX), 0);
    assert_eq!(a.prune(2_000 + MARKER_LIFETIME_MS, u64::MAX), 1);
    assert!(a.is_empty());
}

#[test]
fn a_slot_cant_come_back_with_its_old_key_under_a_false_fingerprint() {
    let old = "04".to_owned() + &"ab".repeat(64);
    let print: String = Sha256::digest(unhex_for_test(&old))[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    table.set(
        "slots/3",
        json!({"state": "disabled", "signing_fingerprint": print}),
        &mut clock,
        10,
    );
    let sneaky = change(
        "slots/3",
        Some(json!({"state": "in_use", "signing": old, "signing_fingerprint": "0000000000000000"})),
        stamp(99, 0, "B"),
    );
    assert_eq!(table.apply(&sneaky, &mut clock), Applied::Refused);
}

fn unhex_for_test(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn stamps_far_in_the_future_are_refused() {
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    let ahead = now_ms() + 2 * MAX_AHEAD_MS;
    let far = change(
        "members/X",
        Some(json!({"name": "x"})),
        stamp(ahead, 0, "B"),
    );
    assert_eq!(table.apply(&far, &mut clock), Applied::Refused);
    let near = change(
        "members/X",
        Some(json!({"name": "x"})),
        stamp(now_ms() + 1000, 0, "B"),
    );
    assert_eq!(table.apply(&near, &mut clock), Applied::Taken);
    let mut worn = Clock::new("C");
    worn.observe(&stamp(u64::MAX, u32::MAX - 1, "B"));
    let _ = worn.stamp(0);
    let last = worn.stamp(0);
    assert_eq!(last.ms, u64::MAX, "no overflow");
}

#[test]
fn a_disabled_slot_stays_disabled_until_refilled_with_a_new_key() {
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    let disabled = json!({"state": "disabled", "signing_fingerprint": "0011"});
    table.set("slots/2", disabled, &mut clock, 10);
    let back = change(
        "slots/2",
        Some(json!({"state": "in_use", "signing_fingerprint": "0011"})),
        stamp(99, 0, "B"),
    );
    assert_eq!(table.apply(&back, &mut clock), Applied::Refused);
    let removed = change("slots/2", None, stamp(99, 1, "B"));
    assert_eq!(table.apply(&removed, &mut clock), Applied::Refused);
    let refilled = change(
        "slots/2",
        Some(json!({"state": "in_use", "signing_fingerprint": "2233"})),
        stamp(99, 2, "B"),
    );
    assert_eq!(table.apply(&refilled, &mut clock), Applied::Taken);
}

#[test]
fn a_removed_member_stays_removed_until_it_joins_again() {
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    table.set(
        "members/S2",
        json!({"removed": true, "join": "j1"}),
        &mut clock,
        10,
    );
    let stale = change(
        "members/S2",
        Some(json!({"name": "Den", "join": "j1"})),
        stamp(99, 0, "S2"),
    );
    assert_eq!(table.apply(&stale, &mut clock), Applied::Refused);
    let rejoined = change(
        "members/S2",
        Some(json!({"name": "Den", "join": "j2"})),
        stamp(99, 1, "A"),
    );
    assert_eq!(table.apply(&rejoined, &mut clock), Applied::Taken);
}

#[test]
fn catching_up_by_digest_index_and_fetch() {
    let mut a = Table::new();
    let mut a_clock = Clock::new("A");
    let mut b = Table::new();
    let mut b_clock = Clock::new("B");
    for (i, key) in ["k1", "k2", "k3"].iter().enumerate() {
        let c = a.set(key, json!(i), &mut a_clock, 10).unwrap();
        b.apply(&c, &mut b_clock);
    }
    assert_eq!(a.digest(), b.digest());
    // B is off; A changes k2 and adds k4; B changes k3 (later).
    a.set("k2", json!("new"), &mut a_clock, 20);
    a.set("k4", json!(4), &mut a_clock, 21);
    b.set("k3", json!("b's"), &mut b_clock, 30);
    assert_ne!(a.digest(), b.digest());
    let b_wants = b.wanted(&a.index());
    let a_wants = a.wanted(&b.index());
    assert_eq!(b_wants, ["k2", "k4"]);
    assert_eq!(a_wants, ["k3"]);
    for c in a.changes_for(&b_wants) {
        b.apply(&c, &mut b_clock);
    }
    for c in b.changes_for(&a_wants) {
        a.apply(&c, &mut a_clock);
    }
    assert_eq!(a, b);
    assert_eq!(a.digest(), b.digest());
}

#[test]
fn a_split_cluster_merges_by_the_rules() {
    // Both halves edit the same field and different fields while split.
    let mut a = Table::new();
    let mut a_clock = Clock::new("A");
    let mut b = Table::new();
    let mut b_clock = Clock::new("B");
    let base = a
        .set("devices/X/name", json!("pad"), &mut a_clock, 1)
        .unwrap();
    b.apply(&base, &mut b_clock);
    a.set("devices/X/name", json!("from A"), &mut a_clock, 100);
    a.set("devices/X/player", json!("1"), &mut a_clock, 101);
    b.set("devices/X/name", json!("from B"), &mut b_clock, 200);
    let (a_before, b_before) = (a.clone(), b.clone());
    for c in a_before.changes_for(&b.wanted(&a_before.index())) {
        b.apply(&c, &mut b_clock);
    }
    for c in b_before.changes_for(&a.wanted(&b_before.index())) {
        a.apply(&c, &mut a_clock);
    }
    assert_eq!(a, b);
    assert_eq!(
        a.get("devices/X/name"),
        Some(&json!("from B")),
        "later edit"
    );
    assert_eq!(
        a.get("devices/X/player"),
        Some(&json!("1")),
        "other field kept"
    );
}

#[test]
fn documents_flatten_to_one_item_per_field_and_back() {
    let doc = json!({
        "general": {"theme": "dark", "start_with_pc": true},
        "devices": {"58:2F:40:00:00:D3": {"name": "pad", "player": "auto"}},
        "odd": {"a/b": 1, "c~d": [1, 2]},
        "empty": {},
    });
    let items = flatten("settings/", &doc);
    assert_eq!(items.get("settings/general/theme"), Some(&json!("dark")));
    assert_eq!(
        items.get("settings/devices/58:2F:40:00:00:D3/player"),
        Some(&json!("auto"))
    );
    assert_eq!(items.get("settings/odd/a~1b"), Some(&json!(1)));
    assert_eq!(items.get("settings/odd/c~0d"), Some(&json!([1, 2])));
    assert_eq!(items.get("settings/empty"), Some(&json!({})));
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    table.set_fields(&Fields::new(), &items, &mut clock, 5);
    assert_eq!(table.document("settings/"), doc);
}

#[test]
fn the_settings_file_round_trips_through_items() {
    use crate::settings::{Config, DeviceSettings};
    let mut config = Config::default();
    config.devices.insert(
        "58:2F:40:00:00:D3".into(),
        DeviceSettings {
            name: Some("Den pad".into()),
            ..DeviceSettings::default()
        },
    );
    config.set_node_name("2307530000006681", Some("Den"));
    let doc = serde_json::to_value(&config).unwrap();
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    let fields = flatten("settings/", &doc);
    let changes = table.set_fields(&Fields::new(), &fields, &mut clock, 5);
    assert!(changes.len() > 20, "one item per field: {}", changes.len());
    let back: Config = serde_json::from_value(table.document("settings/")).unwrap();
    assert_eq!(back, config);
}

#[test]
fn only_fields_edited_since_the_last_look_are_stamped() {
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    let fields = |doc: Value| flatten("s/", &doc);
    let first = fields(json!({"a": 1, "b": {"c": 2, "d": 3}}));
    let none = Fields::new();
    assert_eq!(table.set_fields(&none, &first, &mut clock, 5).len(), 3);
    let next = fields(json!({"a": 1, "b": {"c": 9}}));
    let changes = table.set_fields(&first, &next, &mut clock, 6);
    let keys: Vec<_> = changes
        .iter()
        .map(|c| (c.key.as_str(), c.item.value.is_some()))
        .collect();
    assert_eq!(keys, [("s/b/c", true), ("s/b/d", false)]);
    // A newer server's field, and a value not applied here: left alone.
    table.set("s/from_a_newer_version", json!(1), &mut clock, 7);
    table.set("s/a", json!(5), &mut clock, 7);
    assert!(table.set_fields(&next, &next, &mut clock, 8).is_empty());
    assert_eq!(table.get("s/a"), Some(&json!(5)));
    assert_eq!(table.get("s/from_a_newer_version"), Some(&json!(1)));
}

#[test]
fn a_field_with_no_value_is_the_same_as_no_field_on_both_ends() {
    let doc = json!({"pad": {"name": null, "player": "2"}});
    let fields = flatten("devices/", &doc);
    assert_eq!(fields.len(), 1, "{fields:?}");
    let (mut a, mut a_clock) = (Table::new(), Clock::new("A"));
    let sent = a.set_fields(&Fields::new(), &fields, &mut a_clock, 5);
    let wire = Share::Changes(sent).to_parts().unwrap();
    let mut b = (Table::new(), Clock::new("B"), Session::new(false));
    for part in &wire {
        b.2.receive(part, &mut b.0, &mut b.1).unwrap();
    }
    assert_eq!(a.digest(), b.0.digest());
    assert!(b
        .0
        .set_fields(&Fields::new(), &fields, &mut b.1, 6)
        .is_empty());
    assert!(a
        .set("devices/pad/name", Value::Null, &mut a_clock, 7)
        .is_none());
}

#[test]
fn a_marker_stays_until_every_server_has_had_it_and_then_stays_gone() {
    let old = 1_000;
    let mut a = (Table::new(), Clock::new("A"));
    let set = a.0.set("x", json!(1), &mut a.1, old).unwrap();
    let gone = a.0.delete("x", &mut a.1, old + 1).unwrap();
    let later = old + 2 * MARKER_LIFETIME_MS;
    assert_eq!(a.0.prune(later, old), 0, "one was last in step before it");
    // That one, back with the item, takes the marker however old it is.
    let mut away = (Table::new(), Clock::new("C"));
    away.0.apply(&set, &mut away.1);
    assert_eq!(away.0.apply(&gone, &mut away.1), Applied::Taken);
    assert_eq!(away.0.get("x"), None);
    // Dropped once all have it, and not taken back from one that hasn't
    // dropped it yet.
    assert_eq!(a.0.prune(later, later), 1);
    assert_eq!(a.0.apply(&gone, &mut a.1), Applied::Stale);
    assert!(a.0.is_empty());
}

#[test]
fn a_live_change_is_not_taken_for_the_answer_to_a_fetch() {
    let mut a = (Table::new(), Clock::new("A"));
    a.0.set("k1", json!(1), &mut a.1, 10);
    a.0.set("k2", json!(2), &mut a.1, 10);
    let mut b = (Table::new(), Clock::new("B"), Session::new(false));
    let mut answer = |message| b.2.answer(message, &mut b.0, &mut b.1);
    let live = a.0.set("k3", json!(3), &mut a.1, 11).unwrap();
    assert!(
        !answer(Share::Changes(vec![live])).caught_up,
        "before asking"
    );
    let asked = answer(Share::Index(a.0.index()));
    let live = a.0.set("k4", json!(4), &mut a.1, 12).unwrap();
    assert!(
        !answer(Share::Changes(vec![live])).caught_up,
        "while waiting"
    );
    let [Share::Fetch(keys)] = asked.send.as_slice() else {
        panic!("{asked:?}")
    };
    assert!(answer(Share::Changes(a.0.changes_for(keys))).caught_up);
}

#[test]
fn unknown_items_survive_and_files_round_trip_with_secrets_apart() {
    let dir = std::env::temp_dir().join(format!("blueteeth-share-{}", now_ms()));
    let data = dir.join("data");
    let secrets = dir.join("secrets");
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    table.set("settings/general/theme", json!("dark"), &mut clock, 1);
    table.set(
        "secret/bonds/58:2F:40:00:00:D3",
        json!("c2VjcmV0"),
        &mut clock,
        2,
    );
    table.set("from_a_newer_version/x", json!({"y": 1}), &mut clock, 3);
    table.set("gone", json!(1), &mut clock, 4);
    table.delete("gone", &mut clock, 5);
    let mut written = Written::default();
    table
        .save(&data, &secrets, Some(Adopting::Join), &mut written)
        .unwrap();
    let shared = std::fs::read_to_string(data.join(SHARED_FILE)).unwrap();
    let secret = std::fs::read_to_string(secrets.join(SECRETS_FILE)).unwrap();
    assert!(
        !shared.contains("c2VjcmV0"),
        "secrets stay out of shared.json"
    );
    assert!(secret.contains("c2VjcmV0") && !secret.contains("theme"));
    let loaded = Table::load(&data, &secrets);
    assert_eq!(loaded.table, table);
    assert_eq!(loaded.adopting, Some(Adopting::Join));
    assert!(loaded.complete);
    assert!(!Table::load(&data, &dir.join("none")).complete);
    assert_eq!(
        Table::load(&dir.join("none"), &dir.join("none")),
        Loaded::default()
    );
    std::fs::write(
        secrets.join(SECRETS_FILE),
        b"{\"version\":1,\"items\":{\"secret/k\":\"c2VjcmV0",
    )
    .unwrap();
    let error = read_file(&secrets.join(SECRETS_FILE)).unwrap_err();
    assert!(!error.to_string().contains("c2VjcmV0"), "{error}");
    // Only the one that isn't valid starts afresh.
    let loaded = Table::load(&data, &secrets);
    assert!(!loaded.complete);
    assert_eq!(loaded.adopting, Some(Adopting::Join));
    assert!(loaded
        .table
        .items
        .keys()
        .all(|k| !k.starts_with(SECRET_PREFIX)));
    assert!(!loaded.table.items.is_empty());
    assert!(!secrets.join(SECRETS_FILE).exists(), "set aside");
    // One that can't be read is never written over.
    std::fs::create_dir(secrets.join(SECRETS_FILE)).unwrap();
    let mut loaded = Table::load(&data, &secrets);
    assert!(!loaded.complete);
    table
        .save(&data, &secrets, None, &mut loaded.written)
        .unwrap();
    assert!(secrets.join(SECRETS_FILE).is_dir());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_the_file_that_changed_is_written() {
    let dir = std::env::temp_dir().join(format!("blueteeth-written-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (data, secrets) = (dir.join("data"), dir.join("secrets"));
    let files = [data.join(SHARED_FILE), secrets.join(SECRETS_FILE)];
    let (mut table, mut clock) = (Table::new(), Clock::new("A"));
    let mut written = Written::default();
    table.set("x", json!(1), &mut clock, 1);
    table.set("secret/x", json!(1), &mut clock, 1);
    // Which files a save writes: a mark put in each is gone from those.
    let mut wrote = |table: &Table, adopting| {
        for file in &files {
            if file.exists() {
                std::fs::write(file, "mark").unwrap();
            }
        }
        table.save(&data, &secrets, adopting, &mut written).unwrap();
        [0, 1].map(|n| std::fs::read(&files[n]).unwrap() != b"mark")
    };
    assert_eq!(wrote(&table, None), [true, true]);
    assert_eq!(wrote(&table, None), [false, false]);
    table.set("x", json!(2), &mut clock, 2);
    assert_eq!(wrote(&table, None), [true, false]);
    table.set("secret/x", json!(2), &mut clock, 3);
    assert_eq!(wrote(&table, None), [false, true]);
    assert_eq!(wrote(&table, Some(Adopting::Recover)), [true, false]);
    std::fs::remove_file(&files[1]).unwrap();
    assert_eq!(
        wrote(&table, Some(Adopting::Recover)),
        [false, true],
        "gone"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Runs the exchange between two tables until neither has more to say,
/// as two linked servers would: greetings first, answers sent back,
/// every message split into parts and joined again.
fn sync(a: &mut (Table, Clock, Session), b: &mut (Table, Clock, Session)) -> usize {
    let mut to_b: Vec<Share> = vec![Session::greeting(&a.0, !a.2.shares("secret/x"))];
    let mut to_a: Vec<Share> = vec![Session::greeting(&b.0, !b.2.shares("secret/x"))];
    let mut rounds = 0;
    while !(to_a.is_empty() && to_b.is_empty()) {
        rounds += 1;
        assert!(rounds < 10, "the exchange ends");
        let mut next_a = Vec::new();
        let mut next_b = Vec::new();
        for message in to_b.drain(..) {
            for part in message.to_parts().unwrap() {
                if let Some(reply) = b.2.receive(&part, &mut b.0, &mut b.1).unwrap() {
                    next_a.extend(reply.send);
                }
            }
        }
        for message in to_a.drain(..) {
            for part in message.to_parts().unwrap() {
                if let Some(reply) = a.2.receive(&part, &mut a.0, &mut a.1).unwrap() {
                    next_b.extend(reply.send);
                }
            }
        }
        to_a = next_a;
        to_b = next_b;
    }
    rounds
}

#[test]
fn two_servers_catch_up_through_messages_split_into_parts() {
    let mut a = (Table::new(), Clock::new("A"), Session::new(false));
    let mut b = (Table::new(), Clock::new("B"), Session::new(false));
    // Enough items that every message needs several parts.
    for i in 0..400 {
        a.0.set(
            &format!("settings/devices/{i:04}/name"),
            json!(format!("pad {i}")),
            &mut a.1,
            10,
        );
    }
    b.0.set("settings/general/theme", json!("dark"), &mut b.1, 20);
    assert!(Share::Index(a.0.index()).to_parts().unwrap().len() > 2);
    sync(&mut a, &mut b);
    assert_eq!(a.0, b.0);
    assert_eq!(a.0.len(), 401);
    // In step, the greeting is the whole exchange.
    assert_eq!(sync(&mut a, &mut b), 1);
}

#[test]
fn three_servers_spread_a_change_and_catch_up_one_that_was_off() {
    let mut a = (Table::new(), Clock::new("A"), Session::new(false));
    let mut b = (Table::new(), Clock::new("B"), Session::new(false));
    let mut c = (Table::new(), Clock::new("C"), Session::new(false));
    // C is off. A change on A goes live to B, which passes it on (to C
    // when C is back: here, by catching up from B alone).
    let change =
        a.0.set("settings/general/theme", json!("dark"), &mut a.1, 5)
            .unwrap();
    let reply =
        b.2.answer(Share::Changes(vec![change.clone()]), &mut b.0, &mut b.1);
    assert_eq!(
        reply.taken,
        std::slice::from_ref(&change),
        "taken: pass it on"
    );
    let again = b.2.answer(Share::Changes(vec![change]), &mut b.0, &mut b.1);
    assert!(again.taken.is_empty(), "a duplicate isn't passed on again");
    sync(&mut b, &mut c);
    assert_eq!(c.0.get("settings/general/theme"), Some(&json!("dark")));
    assert_eq!(a.0, c.0);
}

#[test]
fn a_client_catches_up_from_a_server_but_never_changes_it() {
    let mut server = (Table::new(), Clock::new("S"), Session::new(true));
    // The client's session sees a server: the default rules.
    let mut client = (Table::new(), Clock::new("C"), Session::new(false));
    server
        .0
        .set("settings/general/theme", json!("dark"), &mut server.1, 5);
    client.0.set(
        "settings/general/theme",
        json!("its own"),
        &mut client.1,
        99,
    );
    client.0.set("client/only", json!(1), &mut client.1, 99);
    let before = server.0.clone();
    sync(&mut server, &mut client);
    assert_eq!(server.0, before, "the server took nothing");
    assert_eq!(
        client.0.get("settings/general/theme"),
        Some(&json!("its own")),
        "newer stays"
    );
}

/// Secrets a client has no use for, and what its nodes work with.
const KEPT_BACK: [&str; 5] = [
    "secret/accounts/ann",
    "secret/mqtt/password",
    "secret/mqtt/id_key",
    "secret/shared_slot",
    "secret/not_known_yet",
];
const GIVEN: [&str; 4] = [
    "settings/general/theme",
    "secret/bonds/28:CD:C1:00:00:A1/record",
    "secret/shared_identity",
    "secret/identity",
];

fn server_with_secrets(client: bool) -> (Table, Clock, Session) {
    let mut server = (Table::new(), Clock::new("S"), Session::new(client));
    for key in KEPT_BACK.iter().chain(&GIVEN) {
        server.0.set(key, json!(key), &mut server.1, 5);
    }
    server
}

#[test]
fn a_client_is_never_given_the_secrets_it_doesnt_need() {
    // One that asks for them, as 0.9.4 does.
    let mut server = server_with_secrets(true);
    let mut client = (Table::new(), Clock::new("C"), Session::new(false));
    sync(&mut server, &mut client);
    let has: Vec<String> = client.0.index().into_iter().map(|(key, _)| key).collect();
    for key in GIVEN {
        assert!(has.iter().any(|k| k == key), "{key}");
    }
    assert_eq!(has.len(), GIVEN.len(), "{has:?}");
    // By name, however it knows it.
    let keys = KEPT_BACK.map(String::from).to_vec();
    let reply = server
        .2
        .answer(Share::Fetch(keys), &mut server.0, &mut server.1);
    assert_eq!(reply.send, [Share::Changes(vec![])]);
    // In step: the greeting is the whole exchange, on both sides.
    assert_eq!(sync(&mut server, &mut client), 1);
    // Live changes, and an index on its way.
    let all: Vec<String> = KEPT_BACK
        .iter()
        .chain(&GIVEN)
        .map(|k| (*k).into())
        .collect();
    let changes = server.0.changes_for(&all);
    let mut parts = Share::Changes(changes).to_parts().unwrap();
    parts.extend(Share::Index(server.0.index()).to_parts().unwrap());
    parts.extend(Session::greeting(&server.0, false).to_parts().unwrap());
    let mut session = Session::new(false);
    let given: Vec<Share> = for_client(&parts)
        .iter()
        .filter_map(|part| session.join(part).unwrap())
        .collect();
    let [Share::Changes(changes), Share::Index(index)] = given.as_slice() else {
        panic!("{given:?}");
    };
    assert_eq!((changes.len(), index.len()), (GIVEN.len(), GIVEN.len()));
    assert!(changes.iter().all(|c| client_may_read(&c.key)));
    assert!(index.iter().all(|(key, _)| client_may_read(key)));
}

#[test]
fn a_client_and_a_server_of_different_versions_settle() {
    // A 0.9.4 client that holds the secrets already: one index each way
    // per digest, nothing asked for, and seen to be in step.
    let mut server = server_with_secrets(true);
    let mut old_client = server_with_secrets(false);
    assert!(sync(&mut server, &mut old_client) <= 3);
    let index = Share::Index(old_client.0.index());
    let reply = server.2.answer(index, &mut server.0, &mut server.1);
    assert!(reply.same_table && reply.send.is_empty());

    // A client of this version and a 0.9.4 server, which sends it all.
    let mut old_server = server_with_secrets(false);
    let mut client = (Table::new(), Clock::new("C"), Session::new(false));
    client.2.set_own_client(true);
    sync(&mut old_server, &mut client);
    assert_eq!(client.0.len(), GIVEN.len());
    assert!(sync(&mut old_server, &mut client) <= 3);
    let index = Share::Index(old_server.0.index());
    let reply = client.2.answer(index, &mut client.0, &mut client.1);
    assert!(reply.same_table && reply.caught_up && reply.send.is_empty());
    let secret = old_server.0.changes_for(&["secret/shared_slot".into()]);
    let reply = client
        .2
        .answer(Share::Changes(secret), &mut client.0, &mut client.1);
    assert_eq!((reply.left_out, reply.taken.len()), (1, 0));

    // A server that became a client: its copies go, without a marker.
    let mut was_server = server_with_secrets(false).0;
    assert!(was_server.drop_unreadable());
    assert!(!was_server.drop_unreadable());
    assert_eq!(was_server.len(), GIVEN.len());
    assert_eq!(was_server.client_digest(), old_server.0.client_digest());
}

#[test]
fn clients_receive_but_never_send_changes() {
    let mut server = (Table::new(), Clock::new("S"), Session::new(true));
    let change = change(
        "settings/general/theme",
        Some(json!("x")),
        stamp(9, 0, "client"),
    );
    let reply = server
        .2
        .answer(Share::Changes(vec![change]), &mut server.0, &mut server.1);
    assert_eq!(reply.refused, 1);
    assert!(server.0.is_empty());
}

#[test]
fn a_client_writes_only_what_running_its_nodes_needs() {
    let mut table = Table::new();
    let mut clock = Clock::new("S");
    table.set(
        "slots/0",
        json!({"state": "in_use", "signing": "aa"}),
        &mut clock,
        1,
    );
    let c = |key: &str, value: Option<Value>| change(key, value, stamp(9, 0, "client"));
    let may = |change: &Change, table: &Table| client_may_write("RC01", change, table);
    // Its own member item, as a client only.
    let me = json!({"name": "LAPTOP", "role": "client", "join": "j1", "slot": 2});
    assert!(may(&c("members/RC01", Some(me.clone())), &table));
    assert!(
        !may(
            &c(
                "members/RC01",
                Some(json!({"name": "LAPTOP", "join": "j1"}))
            ),
            &table
        ),
        "not a server"
    );
    assert!(
        !may(&c("members/RC02", Some(me.clone())), &table),
        "not another's"
    );
    table.set("members/RC01", me, &mut clock, 2);
    // Slots: free, or its own; never another server's.
    assert!(
        may(&c("slots/2", Some(json!({"state": "in_use"}))), &table),
        "its own"
    );
    assert!(
        may(&c("slots/5", Some(json!({"state": "in_use"}))), &table),
        "free"
    );
    assert!(!may(
        &c("slots/0", Some(json!({"state": "in_use", "signing": "bb"}))),
        &table
    ));
    assert!(!may(
        &c("slots/0", Some(json!({"state": "disabled"}))),
        &table
    ));
    // Nodes: new ones only. Pairings: added, not deleted.
    assert!(may(&c("nodes/N1", Some(json!({"since": 1}))), &table));
    table.set("nodes/N1", json!({"since": 1}), &mut clock, 3);
    assert!(!may(&c("nodes/N1", None), &table));
    // Where and when a node was last connected: its own, as the server.
    let last = |server: &str, at: u64| {
        json!({"since": 1, "last": {"at": at, "server": server, "link": "wifi",
                                        "where": "192.168.1.60:51234"}})
    };
    assert!(may(&c("nodes/N2", Some(last("RC01", 5))), &table), "new");
    assert!(!may(&c("nodes/N2", Some(last("RC02", 5))), &table));
    assert!(
        may(&c("nodes/N1", Some(last("RC01", 5))), &table),
        "its own"
    );
    assert!(!may(&c("nodes/N1", Some(last("RC02", 5))), &table));
    assert!(!may(&c("nodes/N1", Some(json!({"since": 2}))), &table));
    assert!(!may(
        &c("nodes/N1", Some(json!({"since": 1, "x": 1}))),
        &table
    ));
    table.set("nodes/N1", last("RC01", 5), &mut clock, 4);
    assert!(may(&c("nodes/N1", Some(last("RC01", 9))), &table), "newer");
    assert!(!may(&c("nodes/N1", Some(last("RC01", 4))), &table), "older");
    assert!(!may(&c("nodes/N1", Some(json!({"since": 1}))), &table));
    assert!(!may(&c("nodes/N1", None), &table));
    table.set("nodes/N1", last("RC02", 7), &mut clock, 5);
    assert!(may(&c("nodes/N1", Some(last("RC01", 9))), &table), "moved");
    assert!(may(
        &c("secret/bonds/AA:01/record", Some(json!("k"))),
        &table
    ));
    assert!(!may(&c("secret/bonds/AA:01/record", None), &table));
    // Nothing odd, and nothing without end.
    for (key, value) in [
        ("secret/bonds/AA", json!("k")),
        ("secret/bonds/../x/record", json!("k")),
        ("secret/bonds/AA:01/record", json!("k".repeat(5000))),
        ("nodes/a b", json!({"since": 1})),
        ("nodes/N3", json!({"since": 1, "x": "k".repeat(5000)})),
    ] {
        assert!(!may(&c(key, Some(value)), &table), "{key}");
    }
    // Nothing else.
    for key in [
        "settings/general/theme",
        "per_server/RC01/general/autostart",
        "secret/identity",
    ] {
        assert!(!may(&c(key, Some(json!(1))), &table), "{key}");
    }
    // Not a slot another member has, though it says it's its own.
    table.set("members/RC02", json!({"slot": 0}), &mut clock, 6);
    let mine = json!({"name": "LAPTOP", "role": "client", "join": "j1", "slot": 0});
    table.set("members/RC01", mine, &mut clock, 6);
    assert!(!may(
        &c("slots/0", Some(json!({"state": "in_use"}))),
        &table
    ));
    // A client never makes itself a server, whatever it wrote before: one
    // that is let in again is made one by the server that did.
    table.set(
        "members/RC01",
        json!({"name": "LAPTOP", "role": "client", "join": "j1", "removed": true}),
        &mut clock,
        4,
    );
    for item in [
        json!({"name": "LAPTOP", "join": "j2"}),
        json!({"name": "LAPTOP", "join": "j2", "role": "server"}),
    ] {
        assert!(!may(&c("members/RC01", Some(item)), &table));
    }
    assert!(!may(
        &c(
            "members/RC01",
            Some(json!({"name": "LAPTOP", "join": "j1"}))
        ),
        &table
    ));
}

#[test]
fn bad_parts_are_refused() {
    let mut table = Table::new();
    let mut clock = Clock::new("A");
    let mut session = Session::new(false);
    let part = |kind, more, body: &[u8]| Message::Share {
        kind,
        version: SHARE_VERSION,
        more,
        body: ShareBody(body.to_vec()),
    };
    assert_eq!(
        session
            .receive(
                &part(kind::SHARE_DIGEST, false, &[1; 31]),
                &mut table,
                &mut clock
            )
            .unwrap_err(),
        ShareError::Malformed("SHARE_DIGEST")
    );
    assert!(session
        .receive(&part(kind::SHARE_INDEX, true, b"["), &mut table, &mut clock)
        .unwrap()
        .is_none());
    assert_eq!(
        session
            .receive(
                &part(kind::SHARE_FETCH, false, b"]"),
                &mut table,
                &mut clock
            )
            .unwrap_err(),
        ShareError::Interleaved
    );
    let big = vec![b' '; PART_BODY];
    let mut result = Ok(None);
    for _ in 0..=MAX_BODY / PART_BODY {
        result = session.receive(
            &part(kind::SHARE_CHANGES, true, &big),
            &mut table,
            &mut clock,
        );
        if result.is_err() {
            break;
        }
    }
    assert_eq!(result.unwrap_err(), ShareError::TooLarge);
    assert!(session
        .receive(&Message::Ping { cookie: 1 }, &mut table, &mut clock)
        .is_err());
}
