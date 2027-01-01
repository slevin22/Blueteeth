use super::*;
use crate::tunnel::message::IdSource;

#[test]
fn a_node_known_only_from_the_cluster_is_listed_offline_with_its_name() {
    let mut config = Config::default();
    config.nodes.insert(
        "ABCD1234".into(),
        crate::web::settings::NodeSettings {
            name: Some("Den".into()),
            ..Default::default()
        },
    );
    let node = offline_node_json("ABCD1234", &config, Instant::now());
    assert_eq!(node["serial"], "ABCD1234");
    assert_eq!(node["name"], "Den");
    assert_eq!(node["plugged_in"], false);
    assert_eq!(node["firmware"], Value::Null);
}

/// A made-up Wi-Fi node with one controller, and a model holding it.
fn wifi_model() -> Model {
    let mut model = Model::default();
    model.node_found("2307530000006681", Link::Wifi);
    model
}

#[test]
fn delay_is_what_inputs_took_and_falls_back_to_the_checks() {
    let mut model = wifi_model();
    let config = Config::default();
    let t0 = Instant::now();
    let shown = |model: &Model, at: Instant| node_json(&model.nodes[0], &config, at);
    assert_eq!(shown(&model, t0)["delay"], Value::Null, "nothing yet");

    model.node_round_trip("2307530000006681", 2_000);
    for (i, us) in [3000_u64, 9000, 5000].into_iter().enumerate() {
        model.node_check("2307530000006681", t0 + Duration::from_secs(i as u64), us);
    }
    let delay = &shown(&model, t0 + Duration::from_secs(3))["delay"];
    assert_eq!(delay["from"], "checks");
    assert_eq!(delay["typical_ms"], 5.0);
    assert_eq!(delay["worst_ms"], 9.0);

    // An input in the last minute: the delay is the inputs'.
    let now = t0 + Duration::from_secs(10);
    for us in [7000, 8000, 41_000] {
        model.node_input_delay("2307530000006681", now, us);
    }
    let json = shown(&model, now);
    assert_eq!(json["delay"]["from"], "input");
    assert_eq!(json["delay"]["typical_ms"], 8.0);
    assert_eq!(json["delay"]["worst_ms"], 41.0);
    // The shortest check is what it was, for the clock and the warning.
    assert_eq!(json["round_trip_ms"], 2.0);

    // A minute without input: back to the checks.
    model.node_check("2307530000006681", t0 + Duration::from_secs(80), 4000);
    let json = shown(&model, t0 + Duration::from_secs(81));
    assert_eq!(json["delay"]["from"], "checks");
    assert_eq!(json["delay"]["typical_ms"], 4.0);
}

#[test]
fn a_node_with_a_spell_shows_it_and_one_without_shows_null() {
    let mut model = wifi_model();
    let config = Config::default();
    let t0 = Instant::now();
    assert_eq!(
        node_json(&model.nodes[0], &config, t0)["stutter"],
        Value::Null
    );
    for i in 0..6_u64 {
        model.node_input_delay(
            "2307530000006681",
            t0 + Duration::from_millis(250 * i),
            120_000,
        );
    }
    let json = node_json(&model.nodes[0], &config, t0 + Duration::from_secs(2));
    assert_eq!(json["stutter"]["stalls"], 6);
    assert_eq!(json["stutter"]["worst_ms"], 120.0);
    assert_eq!(json["stutter"]["cause"], "unknown");
    assert_eq!(json["stutter"]["ongoing"], true);
    assert_eq!(json["stutter"]["ago_s"], 0.0);
    let later = node_json(&model.nodes[0], &config, t0 + Duration::from_secs(190));
    assert_eq!(later["stutter"]["ongoing"], false);
    assert_eq!(later["stutter"]["ago_s"], 188.8);
}

#[test]
fn usb_nodes_and_computers_are_never_judged() {
    for link in [Link::Usb, Link::Computer] {
        let mut model = Model::default();
        model.node_found("2307530000006682", link);
        let t0 = Instant::now();
        for i in 0..20_u64 {
            model.node_input_delay(
                "2307530000006682",
                t0 + Duration::from_millis(250 * i),
                120_000,
            );
        }
        let json = node_json(
            &model.nodes[0],
            &Config::default(),
            t0 + Duration::from_secs(6),
        );
        assert_eq!(json["stutter"], Value::Null);
        assert_eq!(json["delay"]["worst_ms"], 120.0, "the figures still show");
    }
}

#[test]
fn input_reports_feed_the_delay_but_unsynced_ones_do_not() {
    let mut model = wifi_model();
    connect(
        &mut model,
        "2307530000006681",
        &announced(0, 1, "Pad", 0),
        "1-1",
    );
    let t0 = Instant::now();
    model.input_report("2307530000006681", 0, t0, None, None);
    assert_eq!(
        node_json(&model.nodes[0], &Config::default(), t0)["delay"],
        Value::Null
    );
    model.input_report("2307530000006681", 0, t0, Some(6000), None);
    assert_eq!(
        node_json(&model.nodes[0], &Config::default(), t0)["delay"]["typical_ms"],
        6.0
    );
    model.node_stopped("2307530000006681");
    assert_eq!(
        node_json(&model.nodes[0], &Config::default(), t0)["delay"],
        Value::Null
    );
}

#[test]
fn a_node_whose_session_runs_never_shows_offline() {
    let (mut model, config) = (Model::default(), Config::default());
    let now = Instant::now();
    let shown = |model: &Model| node_json(&model.nodes[0], &config, now);
    model.node_found("N1", Link::Wifi);
    assert!(!model.node_alive("N1", Link::Wifi), "nothing to put right");

    // Removed while its session runs; the next thing the session says
    // makes an offline entry, which was the bug.
    model.nodes.clear();
    model.node_round_trip("N1", 4000);
    assert_eq!(shown(&model)["plugged_in"], false);
    assert!(model.node_alive("N1", Link::Wifi), "put right");
    let node = shown(&model);
    assert_eq!(node["plugged_in"], true);
    assert_eq!(node["link"], "wifi");
    assert_eq!(node["last_seen"], Value::Null);
    assert!(node["round_trip_ms"].is_number(), "what it knew stays");

    // The entry gone altogether, and a node on USB.
    model.nodes.clear();
    assert!(model.node_alive("N1", Link::Usb));
    assert_eq!(model.nodes.len(), 1);
    assert_eq!(shown(&model)["link"], "usb");
    assert_eq!(shown(&model)["via"], json!({"link": "usb", "where": "USB"}));
    assert!(!model.node_alive("N1", Link::Usb), "once is enough");

    // A session that ended is offline, as before.
    model.node_stopped("N1");
    assert_eq!(shown(&model)["plugged_in"], false);
}

#[test]
fn a_node_remembers_how_it_was_connected_and_when_it_stopped() {
    let mut model = Model::default();
    let config = Config::default();
    let now = Instant::now();
    let node = |model: &Model| node_json(&model.nodes[0], &config, now);
    model.node_found("N1", Link::Usb);
    let first = node(&model);
    assert_eq!(first["last_seen"], Value::Null, "connected");
    assert_eq!(first["via"], json!({"link": "usb", "where": "USB"}));
    model.node_via("N1", "usb", Some("COM9"));
    assert_eq!(node(&model)["via"]["where"], "COM9");
    model.node_stopped("N1");
    let off = node(&model);
    assert_eq!(off["via"], Value::Null);
    assert_eq!(off["last_seen"]["link"], "usb");
    assert_eq!(off["last_seen"]["where"], "COM9");
    assert_eq!(off["last_seen"]["this"], true);
    // Over Wi-Fi: the peer's address, and no `where` before it's known.
    model.node_found("N2", Link::Wifi);
    assert_eq!(model.nodes[1].seen.as_ref().unwrap().1.place, None);
    model.node_via("N2", "wifi", Some("192.168.1.60:51234"));
    model.node_stopped("N2");
    let wifi = node_json(&model.nodes[1], &config, now);
    assert_eq!(wifi["last_seen"]["where"], "192.168.1.60:51234");
    assert_eq!(wifi["link"], "wifi");
    // Its own adapter.
    model.node_found("N3", Link::Usb);
    model.node_via("N3", "adapter", None);
    model.node_stopped("N3");
    let adapter = node_json(&model.nodes[2], &config, now);
    assert_eq!(adapter["last_seen"]["link"], "adapter");
    assert_eq!(adapter["last_seen"]["where"], Value::Null);
}

#[test]
fn a_main_computers_link_has_no_last_seen() {
    let mut model = Model::default();
    let config = Config::default();
    model.node_found("RC000000000000AA", Link::Computer);
    model.node_via("RC000000000000AA", "wifi", Some("192.168.1.61:51234"));
    model.node_stopped("RC000000000000AA");
    let node = node_json(&model.nodes[0], &config, Instant::now());
    assert_eq!(node["last_seen"], Value::Null);
    assert_eq!(node["via"], Value::Null);
    // A node never found has none either.
    let never = offline_node_json("2307530000006681", &config, Instant::now());
    assert_eq!(never["last_seen"], Value::Null);
}

fn announced(dev: u8, last: u8, name: &str, product_id: u16) -> DevConnected {
    DevConnected {
        dev,
        transport: Transport::Classic,
        address_type: 0,
        address: [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, last],
        id_source: IdSource::Unknown,
        vendor_id: NINTENDO_VENDOR_ID,
        product_id,
        version: 0,
        name: name.into(),
        descriptor: Vec::new(),
    }
}

fn connect(model: &mut Model, serial: &str, dev: &DevConnected, busid: &str) {
    let presented = Presented {
        dev,
        family: "Switch Pro Controller, from Joy-Con",
        busid,
    };
    model.device_connected(serial, &presented);
}

fn service() -> Value {
    json!({"version": "0", "usbip": true, "started": "1970-01-01T00:00:00Z"})
}

#[test]
fn a_merged_pair_points_both_ways_and_is_labelled() {
    let mut model = Model::default();
    model.node_found("N1", Link::Usb);
    connect(
        &mut model,
        "N1",
        &announced(0, 1, "Joy-Con (L)", 0x2006),
        "1-1",
    );
    connect(
        &mut model,
        "N1",
        &announced(1, 2, "Joy-Con (R)", 0x2007),
        "1-1",
    );
    connect(
        &mut model,
        "N1",
        &announced(2, 3, "Pro Controller", 0x2009),
        "1-2",
    );
    let state = model.state_json(&Config::default(), &service(), Instant::now());
    let devices = state["devices"].as_array().unwrap();
    assert_eq!(devices[0]["pair_with"], "AA:BB:CC:DD:EE:02");
    assert_eq!(devices[1]["pair_with"], "AA:BB:CC:DD:EE:01");
    assert_eq!(devices[0]["label"], "Joy-Con (L) + (R)");
    assert_eq!(devices[2]["pair_with"], Value::Null);
    assert_eq!(devices[2]["label"], "Pro Controller");
    assert_eq!(state["nodes"][0]["devices"], 3);
    assert_eq!(state["nodes"][0]["name"], "Node N1");
    assert_eq!(state["nodes"][0]["max_devices"], 5);
}

#[test]
fn a_pair_across_nodes_and_the_partners_a_joycon_can_choose() {
    let mut model = Model::default();
    model.node_found("N1", Link::Usb);
    model.node_found("N2", Link::Usb);
    let left = announced(0, 1, "Joy-Con (L)", 0x2006);
    connect(&mut model, "N1", &left, "1-1");
    connect(
        &mut model,
        "N2",
        &announced(0, 2, "Joy-Con (R)", 0x2007),
        "1-1",
    );
    connect(
        &mut model,
        "N2",
        &announced(1, 3, "Joy-Con 2 (R)", 0),
        "1-2",
    );
    model.device_disconnected("N2", 1);
    model.remember_name("AA:BB:CC:DD:EE:04", "Joy-Con (R)");
    model.remember_name("AA:BB:CC:DD:EE:05", "Joy-Con (L)");
    let mut config = Config::default();
    config
        .patch_device("AA:BB:CC:DD:EE:04", &json!({"name": "Spare R"}))
        .unwrap();
    config
        .patch_device(
            "AA:BB:CC:DD:EE:01",
            &json!({"joycon_partner": "AA:BB:CC:DD:EE:09"}),
        )
        .unwrap();
    let state = model.state_json(&config, &service(), Instant::now());
    let devices = state["devices"].as_array().unwrap();
    assert_eq!(
        devices[0]["pair_with"], "AA:BB:CC:DD:EE:02",
        "through two nodes"
    );
    assert_eq!(devices[0]["label"], "Joy-Con (L) + (R)");
    let joycon = &devices[0]["joycon"];
    assert_eq!(joycon["side"], "left");
    let choices: Vec<(&str, &str, bool)> = joycon["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["address"].as_str().unwrap(),
                c["name"].as_str().unwrap(),
                c["connected"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        choices,
        vec![
            ("AA:BB:CC:DD:EE:02", "Joy-Con (R)", true),
            ("AA:BB:CC:DD:EE:03", "Joy-Con 2 (R)", false),
            ("AA:BB:CC:DD:EE:04", "Spare R", false),
            ("AA:BB:CC:DD:EE:09", "AA:BB:CC:DD:EE:09", false),
        ]
    );
    assert_eq!(devices[1]["joycon"]["side"], "right");
    assert_eq!(
        devices[1]["joycon"]["choices"][0]["address"],
        "AA:BB:CC:DD:EE:01"
    );
    assert_eq!(
        devices[1]["joycon"]["choices"][1]["address"],
        "AA:BB:CC:DD:EE:05"
    );
}

#[test]
fn link_quality_follows_the_device_across_nodes() {
    let mut model = Model::default();
    let t0 = Instant::now();
    let pad = announced(3, 1, "Pro Controller", 0x2009);
    connect(&mut model, "N1", &pad, "1-1");
    model.link_quality("N1", 3, Some(-58), t0);
    model.link_quality("N1", 9, Some(-40), t0); // unknown dev: ignored
    let state = model.state_json(&Config::default(), &service(), t0);
    assert_eq!(state["devices"][0]["rssi"], -58);
    assert_eq!(state["features"]["signal"], true);

    // Reconnects on another node under another index: same history.
    model.device_disconnected("N1", 3);
    let state = model.state_json(&Config::default(), &service(), t0);
    assert_eq!(state["devices"][0]["rssi"], Value::Null);
    let pad = announced(0, 1, "Pro Controller", 0x2009);
    connect(&mut model, "N2", &pad, "2-1");
    let t1 = t0 + Duration::from_secs(1);
    model.link_quality("N2", 0, Some(-71), t1);
    model.link_quality("N2", 0, None, t1 + Duration::from_secs(1));
    let history = model
        .signal
        .json("AA:BB:CC:DD:EE:01", t1, SystemTime::now());
    assert_eq!(history["nodes"][0]["node"], "N1");
    assert_eq!(history["nodes"][1]["node"], "N2");
    assert_eq!(history["nodes"][1]["points"][0][1], -71);
    assert_eq!(model.signal.device_count(), 1);
    // 127 (no reading): no signal now.
    let state = model.state_json(&Config::default(), &service(), t1 + Duration::from_secs(1));
    assert_eq!(state["devices"][0]["rssi"], Value::Null);
}

#[test]
fn joycon_2_pairs_and_owner_names() {
    let mut model = Model::default();
    connect(
        &mut model,
        "N1",
        &announced(0, 1, "Joy-Con 2 (L)", 0),
        "1-1",
    );
    connect(
        &mut model,
        "N1",
        &announced(1, 2, "Joy-Con 2 (R)", 0),
        "1-1",
    );
    let mut config = Config::default();
    assert_eq!(
        model.label(&model.devices[0], &config),
        "Joy-Con 2 (L) + (R)"
    );
    config
        .patch_device("AA:BB:CC:DD:EE:02", &json!({"name": "Desk"}))
        .unwrap();
    let both = |config: &Config| {
        let name = model.label(&model.devices[1], config);
        assert_eq!(model.label(&model.devices[0], config), name);
        name
    };
    assert_eq!(both(&config), "Desk");
    // The right half's name counts, without its side.
    let mut name = |address: &str, name: Value| {
        config
            .patch_device(address, &json!({ "name": name }))
            .unwrap();
        both(&config)
    };
    assert_eq!(name("AA:BB:CC:DD:EE:01", json!("Sofa")), "Desk");
    assert_eq!(name("AA:BB:CC:DD:EE:02", json!("Red (R)")), "Red");
    let plain = json!("Joy-Con 2 (R)");
    assert_eq!(name("AA:BB:CC:DD:EE:02", plain.clone()), "Sofa");
    assert_eq!(
        name("AA:BB:CC:DD:EE:01", Value::Null),
        "Joy-Con 2 (L) + (R)"
    );
}

#[test]
fn devices_stay_listed_after_disconnecting() {
    let mut model = Model::default();
    connect(&mut model, "N1", &announced(0, 1, "Joy-Con (L)", 0), "1-1");
    connect(&mut model, "N1", &announced(1, 2, "Joy-Con (R)", 0), "1-1");
    model.device_disconnected("N1", 1);
    let left = &model.devices[0];
    assert_eq!(model.pair_with(left).map(|d| d.address.as_str()), None);
    assert_eq!(model.label(left, &Config::default()), "Joy-Con (L)");
    let right = &model.devices[1];
    assert!(!right.connected);
    assert_eq!(right.node, None);

    model.node_stopped("N1");
    assert!(!model.devices[0].connected);
    assert!(!model.nodes[0].plugged_in);
    assert_eq!(model.devices.len(), 2);
    assert_eq!(model.devices[0].node, None);
}

#[test]
fn a_device_moving_node_is_listed_once() {
    let mut model = Model::default();
    connect(&mut model, "N1", &announced(0, 1, "Pad", 0), "1-1");
    connect(&mut model, "N2", &announced(3, 1, "Pad", 0), "2-1");
    assert_eq!(model.devices.len(), 1);
    assert_eq!(model.devices[0].node.as_deref(), Some("N2"));
    assert!(model.nodes[0].devs.is_empty());
    model.node_stopped("N1");
    assert!(model.devices[0].connected, "N1 stopping doesn't touch it");
}

#[test]
fn players_json_names_custom_first_then_remembered() {
    let mut config = Config::default();
    config
        .patch_device(
            "AA:00:00:00:00:01",
            &json!({"player": "1", "name": "Dad's pad"}),
        )
        .unwrap();
    config
        .patch_device("AA:00:00:00:00:02", &json!({"player": "2"}))
        .unwrap();
    config
        .patch_device("AA:00:00:00:00:03", &json!({"player": "3"}))
        .unwrap();
    let mut model = Model::default();
    assert!(model.remember_name("AA:00:00:00:00:01", "Xbox Wireless Controller"));
    assert!(model.remember_name("AA:00:00:00:00:02", "DualSense"));
    assert!(!model.remember_name("AA:00:00:00:00:02", "DualSense"));
    assert!(model.remember_name("AA:00:00:00:00:02", "DualSense Edge"));
    model.set_player_rules(config.player_rules(""));
    let players = model.players_json(&config);
    assert_eq!(players["names"]["1"], "Dad's pad");
    assert_eq!(players["names"]["2"], "DualSense Edge");
    assert_eq!(players["names"]["3"], Value::Null);
    assert!(players["names"].get("4").is_none(), "free slots have none");
}

#[test]
fn old_settings_files_still_load() {
    let config = Config::from_toml("[devices.\"AA:00:00:00:00:01\"]\nplayer = \"2\"\n").unwrap();
    assert_eq!(config.devices["AA:00:00:00:00:01"].player, "2");
}

#[test]
fn players_come_from_device_settings() {
    let mut config = Config::default();
    config
        .patch_device("AA:00:00:00:00:01", &json!({"player": "2"}))
        .unwrap();
    config
        .patch_device("AA:00:00:00:00:02", &json!({"player": "7"}))
        .unwrap();
    let mut model = Model::default();
    model.set_player_rules(config.player_rules(""));
    let players = model.players_json(&config);
    assert_eq!(players["slots"], 4);
    assert_eq!(players["assigned"]["1"], Value::Null);
    assert_eq!(players["assigned"]["2"], "AA:00:00:00:00:01");
    assert_eq!(
        players["assigned"].as_object().unwrap().len(),
        4,
        "7 is past the slots"
    );
}

#[test]
fn a_lent_player_has_its_number_when_its_back() {
    let mut model = Model::default();
    let pad = |n: u8| address_text(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, n]);
    let join = |model: &mut Model, dev: u8, busid: &str| {
        connect(
            model,
            "N",
            &announced(dev, dev, "Pro Controller", 0x2009),
            busid,
        );
    };
    model.node_found("N", Link::Usb);
    // A pair (2 and 3) after player 1, which leaves.
    join(&mut model, 1, "1-1");
    join(&mut model, 2, "1-2");
    join(&mut model, 3, "1-2");
    let slots = |model: &Model| [2, 3, 4].map(|n| model.player_slot(&pad(n)));
    assert_eq!(slots(&model), [Some(2), Some(2), None]);
    model.device_disconnected("N", 1);

    // Lent, both halves: another one connecting takes the free slot.
    let start = Instant::now();
    for dev in [2, 3] {
        model.device_lent(&pad(dev), start);
        model.device_disconnected("N", dev);
    }
    join(&mut model, 4, "1-3");
    assert_eq!(slots(&model), [Some(2), Some(2), Some(1)]);
    let later = start + LENT_LINGER * 3;
    assert!(model.lent_over(|_| true, later).is_empty(), "still lent");
    // Back, one half after the other, as a new virtual device.
    join(&mut model, 3, "1-4");
    assert_eq!(slots(&model), [Some(2), Some(2), Some(1)]);
    join(&mut model, 2, "1-4");
    assert_eq!(slots(&model), [Some(2), Some(2), Some(1)]);
    assert!(model.lent_over(|_| false, later + LENT_LINGER).is_empty());

    // One that never comes back gives its slot up.
    model.device_lent(&pad(4), later);
    model.device_disconnected("N", 4);
    assert_eq!(slots(&model)[2], Some(1));
    let over = model.lent_over(|_| false, later + LENT_LINGER);
    assert_eq!(over, [pad(4)]);
    assert_eq!(slots(&model)[2], None);
}

#[test]
fn live_slots_follow_connects_pairs_and_the_grace_period() {
    let mut config = Config::default();
    let pinned = "AA:BB:CC:DD:EE:05";
    config
        .patch_device(pinned, &json!({"player": "4", "name": "Gran's pad"}))
        .unwrap();
    let mut model = Model::default();
    model.set_player_rules(config.player_rules(""));
    model.node_found("N1", Link::Usb);
    let epoch = |m: &Model| m.players_epoch.load(Ordering::Relaxed);
    let start = epoch(&model);
    connect(
        &mut model,
        "N1",
        &announced(0, 1, "Pro Controller", 0x2009),
        "1-1",
    );
    connect(
        &mut model,
        "N1",
        &announced(1, 2, "Joy-Con (L)", 0x2006),
        "1-2",
    );
    connect(
        &mut model,
        "N1",
        &announced(2, 3, "Joy-Con (R)", 0x2007),
        "1-2",
    );
    connect(&mut model, "N1", &announced(3, 4, "Keyboard", 0), "1-3");
    assert!(epoch(&model) > start);
    let state = model.state_json(&config, &service(), Instant::now());
    let slots: Vec<&Value> = state["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["player_slot"])
        .collect();
    assert_eq!(slots, [&json!(1), &json!(2), &json!(2), &Value::Null]);
    let players = &state["players"];
    assert_eq!(
        (&players["on_leave"], &players["pinned_away"]),
        (&json!("keep"), &json!("hold"))
    );
    let live = &players["live"];
    assert_eq!(
        live["1"],
        json!({"address": "AA:BB:CC:DD:EE:01", "addresses": ["AA:BB:CC:DD:EE:01"],
                   "name": "Pro Controller", "connected": true, "pinned": false,
                   "held": false, "lent_by": null, "given": false})
    );
    assert_eq!(
        live["2"]["addresses"],
        json!(["AA:BB:CC:DD:EE:02", "AA:BB:CC:DD:EE:03"])
    );
    assert_eq!(live["2"]["name"], "Joy-Con (L) + (R)");
    assert_eq!(live["3"], Value::Null);
    assert_eq!(
        live["4"],
        json!({"address": pinned, "addresses": [pinned], "name": "Gran's pad",
                   "connected": false, "pinned": true, "held": true, "lent_by": null,
                   "given": false})
    );
    assert_eq!(players["unnumbered"], json!([]));

    // Away for its grace period: the Pro Controller keeps slot 1.
    model.device_parked("AA:BB:CC:DD:EE:01", true);
    model.device_disconnected("N1", 0);
    assert_eq!(model.player_slot("AA:BB:CC:DD:EE:01"), Some(1));
    assert_eq!(model.players_json(&config)["live"]["1"]["connected"], false);
    model.device_parked("AA:BB:CC:DD:EE:01", false);
    assert_eq!(model.player_slot("AA:BB:CC:DD:EE:01"), None);
    assert_eq!(model.players_json(&config)["live"]["1"], Value::Null);

    // Lent out: an Auto player in slot 4 says whose it is.
    config
        .patch_settings(&json!({"players": {"pinned_away": "lend"}}))
        .unwrap();
    model.set_player_rules(config.player_rules(""));
    for dev in [5, 6, 7] {
        connect(
            &mut model,
            "N1",
            &announced(dev, dev + 1, "Pro Controller", 0x2009),
            &format!("1-{dev}"),
        );
    }
    assert_eq!(model.player_slot_of_busid("1-7"), Some(4));
    let live = &model.players_json(&config)["live"];
    assert_eq!(live["4"]["lent_by"], pinned);
    assert_eq!(live["4"]["address"], "AA:BB:CC:DD:EE:08");
}

#[test]
fn reports_latency_and_battery_are_kept() {
    let mut model = Model::default();
    connect(&mut model, "N1", &announced(0, 1, "Pad", 0), "1-1");
    let start = Instant::now();
    for i in 0..=100 {
        let at = start + Duration::from_millis(10 * i);
        model.input_report("N1", 0, at, Some(800), Some(60));
    }
    let now = start + Duration::from_millis(1000);
    let json = model.device_json(&model.devices[0], &Config::default(), now);
    assert_eq!(json["reports_per_s"], 101.0);
    assert_eq!(json["latency_ms"], 0.8);
    assert_eq!(json["battery"], 60);
    let later = start + Duration::from_secs(10);
    assert!(
        model.devices[0].reports.per_s(later) < 1.0,
        "stops count as 0"
    );
}

#[test]
fn diagnose_shows_live_controls_and_the_last_real_input() {
    let mut model = Model::default();
    let mut config = Config::default();
    model.node_found("N1", Link::Wifi);
    connect(&mut model, "N1", &announced(0, 1, "Pad", 0x2009), "1-1");
    let me = "AA:BB:CC:DD:EE:01";
    let start = Instant::now();
    model.device_can_identify("N1", 0, true);
    let held = xbox360::State {
        buttons: button::A | button::DPAD_UP,
        left_x: -32768,
        right_trigger: 255,
        ..xbox360::State::default()
    };
    model.device_controls("N1", 0, held, true, start);
    // The same report again later: not new input.
    model.device_controls("N1", 0, held, false, start + Duration::from_secs(3));
    model.node_round_trip("N1", 21_000);
    let now = start + Duration::from_secs(4);
    let json = model.diagnose_json(me, &config, now).unwrap();
    assert_eq!(json["identify"], true);
    assert_eq!(json["link"], "wifi");
    assert_eq!(json["round_trip_ms"], 21.0);
    assert_eq!(json["last_input_s"], 4.0);
    assert_eq!(json["controls"]["buttons"], json!(["A", "Up"]));
    assert_eq!(json["controls"]["left_x"], -32768);
    assert_eq!(json["controls"]["right_trigger"], 255);
    // The node's round trip is over the default 15 ms warning.
    let state = model.state_json(&config, &service(), now);
    assert_eq!(state["nodes"][0]["latency_warning"], true);
    config
        .patch_settings(&json!({"network": {"latency_warn_ms": 30}}))
        .unwrap();
    let state = model.state_json(&config, &service(), now);
    assert_eq!(state["nodes"][0]["latency_warning"], false);
    model.device_disconnected("N1", 0);
    assert!(model.diagnose_json(me, &config, now).is_none());
    assert_eq!(
        model.device_json(&model.devices[0], &config, now)["identify"],
        false
    );
}

#[test]
fn a_node_on_usb_is_on_wifi_too_once_it_says_so() {
    let mut m = Model::default();
    m.node_found("N1", Link::Usb);
    assert!(!m.node_on_wifi("N1"));
    let mut status = WifiStatus {
        configured: true,
        link_status: 1,
        rssi: -50,
        ipv4: std::net::Ipv4Addr::new(192, 168, 1, 20),
        net: 0,
        ssid: "example".into(),
        channel: 11,
    };
    m.node_wifi("N1", status.clone());
    assert!(!m.node_on_wifi("N1"), "still joining");
    status.link_status = 3;
    m.node_wifi("N1", status);
    assert!(m.node_on_wifi("N1"));
    assert!(!m.node_on_wifi("N2"));
}

#[test]
fn nodes_show_their_link_and_wifi() {
    let mut model = Model::default();
    let config = Config::default();
    model.node_found("N1", Link::Wifi);
    let state = model.state_json(&config, &service(), Instant::now());
    assert_eq!(state["nodes"][0]["link"], "wifi");
    assert_eq!(state["nodes"][0]["plugged_in"], true);
    assert_eq!(state["nodes"][0]["wifi"], Value::Null);
    assert_eq!(state["features"]["wifi_setup"], true);
    assert_eq!(model.node_link("N1"), Some((Link::Wifi, None)));

    model.node_wifi(
        "N1",
        WifiStatus {
            configured: true,
            link_status: 3,
            rssi: -61,
            ipv4: std::net::Ipv4Addr::new(192, 168, 1, 40),
            net: 3,
            ssid: "Home".into(),
            channel: 11,
        },
    );
    let state = model.state_json(&config, &service(), Instant::now());
    assert_eq!(
        state["nodes"][0]["wifi"],
        json!({"configured": true, "state": "connected", "ssid": "Home",
                   "ip": "192.168.1.40", "rssi": -61, "channel": 11, "net": "connected"})
    );

    let unset = WifiStatus {
        configured: false,
        link_status: 0,
        rssi: 0,
        ipv4: std::net::Ipv4Addr::UNSPECIFIED,
        net: 0,
        ssid: String::new(),
        channel: 0,
    };
    assert_eq!(
        wifi_json(&unset),
        json!({"configured": false, "state": "not_set", "ssid": null,
                   "ip": null, "rssi": null, "channel": null, "net": "idle"})
    );
    for (code, state) in [
        (-3, "wrong_password"),
        (-2, "not_found"),
        (-1, "failed"),
        (0, "down"),
        (1, "joining"),
        (2, "no_address"),
    ] {
        let status = WifiStatus {
            configured: true,
            link_status: code,
            ..unset.clone()
        };
        assert_eq!(wifi_json(&status)["state"], state);
    }
    model.node_stopped("N1");
    assert_eq!(model.node_link("N1"), None);
}

#[test]
fn wifi_scans_show_running_done_and_timed_out() {
    let mut model = Model::default();
    let config = Config::default();
    let start = Instant::now();
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    model.node_found("N1", Link::Usb);
    let state = model.state_json(&config, &service(), start);
    assert_eq!(state["nodes"][0]["wifi_scan"], Value::Null);
    assert_eq!(state["features"]["wifi_scan"], true);

    model.node_scan_started("N1", start, wall);
    let state = model.state_json(&config, &service(), start + Duration::from_secs(2));
    assert_eq!(
        state["nodes"][0]["wifi_scan"],
        json!({"scanning": true, "networks": [], "at": null})
    );
    let state = model.state_json(&config, &service(), start + Duration::from_secs(11));
    let scan = &state["nodes"][0]["wifi_scan"];
    assert_eq!(scan["scanning"], false);
    assert_eq!(scan["ok"], false);
    assert_eq!(scan["networks"], json!([]));
    assert_eq!(scan["at"], rfc3339(wall + Duration::from_secs(10)));

    let net = |ssid: &str, rssi, secured, channel| WifiNetwork {
        ssid: ssid.into(),
        rssi,
        secured,
        channel,
    };
    let found = model.node_scan_result(
        "N1",
        0,
        vec![net("Far", -80, true, 1), net("Near", -40, false, 6)],
        wall,
    );
    assert_eq!(found, 2);
    let state = model.state_json(&config, &service(), start + Duration::from_secs(3));
    let scan = &state["nodes"][0]["wifi_scan"];
    assert_eq!(scan["scanning"], false);
    assert_eq!(scan["ok"], true);
    assert_eq!(scan["at"], rfc3339(wall));
    assert_eq!(
        scan["networks"],
        json!([
            {"ssid": "Near", "rssi": -40, "secured": false, "channel": 6},
            {"ssid": "Far", "rssi": -80, "secured": true, "channel": 1},
        ])
    );

    model.node_scan_started("N1", start, wall);
    let state = model.state_json(&config, &service(), start);
    let scan = &state["nodes"][0]["wifi_scan"];
    assert_eq!(scan["scanning"], true);
    assert_eq!(scan["networks"].as_array().map(Vec::len), Some(2));
    assert_eq!(scan["at"], rfc3339(wall), "last results while scanning");

    model.node_scan_result("N1", 1, Vec::new(), wall);
    let state = model.state_json(&config, &service(), start);
    assert_eq!(state["nodes"][0]["wifi_scan"]["ok"], false);
}

#[test]
fn rates_start_at_zero() {
    assert!(Rate::default().per_s(Instant::now()).abs() < f64::EPSILON);
}

#[test]
fn unseen_devices_have_the_state_shape() {
    let model = Model::default();
    let json =
        model.device_json_by_address("AA:00:00:00:00:09", &Config::default(), Instant::now());
    assert_eq!(json["connected"], false);
    assert_eq!(json["settings"]["player"], "auto");
    assert_eq!(json["xbox360"], "unknown");
}

#[test]
fn devices_say_what_xbox_360_means_for_them() {
    let mut model = Model::default();
    // A Joy-Con can be presented as an Xbox 360 controller.
    connect(
        &mut model,
        "N1",
        &announced(0, 1, "Joy-Con (L)", 0x2006),
        "1-1",
    );
    // A keyboard can't, however it's set.
    let keyboard = DevConnected {
        vendor_id: 0x046D,
        product_id: 0xB35B,
        descriptor: vec![0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0],
        ..announced(1, 2, "Keyboard", 0)
    };
    connect(&mut model, "N1", &keyboard, "1-2");
    // A Wii U Pro Controller already is one.
    connect(
        &mut model,
        "N1",
        &announced(2, 3, "Nintendo RVL-CNT-01-UC", 0x0330),
        "1-3",
    );
    let now = Instant::now();
    let option =
        |i: usize| model.device_json(&model.devices[i], &Config::default(), now)["xbox360"].clone();
    assert_eq!(option(0), "available");
    assert_eq!(option(1), "none");
    assert_eq!(option(2), "native");
}
#[test]
fn a_node_updating_over_wifi_has_its_trial_time_to_come_back() {
    let config = Config::default();
    let service = json!({});
    let update = |model: &Model, at: Instant| {
        model.state_json(&config, &service, at)["nodes"][0]["update"].clone()
    };
    let mut model = Model::default();
    model.node_found("N1", Link::Wifi);
    model.node_hello("N1", [0, 9, 0], 1, 5);
    model.update_started("N1", [0, 9, 1], 2000);
    let restarted = Instant::now();
    model.update_phase("N1", UpdatePhase::Restarting(restarted));
    model.node_stopped("N1");
    // 38 s to rejoin Wi-Fi (node A, 2026-12-16) is still restarting.
    let rejoining = restarted + Duration::from_secs(38);
    assert_eq!(update(&model, rejoining)["state"], "restarting");
    let late = restarted + UPDATE_RESTART_TIMEOUT_WIFI + Duration::from_secs(1);
    assert_eq!(update(&model, late)["state"], "failed");
    assert!(update(&model, late)["error"]
        .as_str()
        .unwrap()
        .contains("190 s"));
}

#[test]
fn updates_end_done_rolled_back_failed_or_timed_out() {
    let config = Config::default();
    let service = json!({});
    let now = Instant::now();
    let update = |model: &Model, at: Instant| {
        model.state_json(&config, &service, at)["nodes"][0]["update"].clone()
    };
    let mut model = Model::default();
    model.node_found("N1", Link::Usb);
    model.node_hello("N1", [0, 9, 0], 1, 5);
    assert_eq!(update(&model, now)["state"], "idle");
    assert!(!model.update_running("N1", now));

    model.update_started("N1", [0, 9, 1], 2000);
    model.update_progress("N1", 500);
    assert_eq!(
        update(&model, now),
        json!({"state": "sending", "percent": 25, "error": null, "version": "0.9.1"})
    );
    assert!(model.update_running("N1", now));
    model.update_phase("N1", UpdatePhase::Verifying);
    assert_eq!(update(&model, now)["state"], "verifying");
    model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
    model.node_stopped("N1");
    assert_eq!(update(&model, now)["state"], "restarting", "expected to go");
    assert!(model.update_running("N1", now));
    let late = now + UPDATE_RESTART_TIMEOUT + Duration::from_secs(1);
    assert_eq!(update(&model, late)["state"], "failed");
    assert!(update(&model, late)["error"]
        .as_str()
        .unwrap()
        .contains("30 s"));
    assert!(!model.update_running("N1", late));
    model.node_found("N1", Link::Wifi);
    assert_eq!(
        model.node_hello("N1", [0, 9, 1], 1, 5),
        Some(UpdateEvent::Confirming)
    );
    assert_eq!(update(&model, now)["state"], "confirming");
    let confirmed = Instant::now() + UPDATE_CONFIRM_WINDOW;
    assert_eq!(update(&model, confirmed)["state"], "done");
    assert!(!model.update_running("N1", confirmed));

    model.update_started("N1", [0, 9, 2], 2000);
    model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
    assert!(matches!(
        model.node_hello("N1", [0, 9, 1], 1, 5),
        Some(UpdateEvent::RolledBack(_))
    ));
    let rolled = update(&model, now);
    assert_eq!(rolled["state"], "failed");
    assert_eq!(
        rolled["error"],
        "Rolled back: the node came back on 0.9.1, not 0.9.2"
    );

    model.update_started("N1", [0, 9, 2], 2000);
    model.node_stopped("N1");
    let dropped = update(&model, now);
    assert_eq!(dropped["state"], "failed");
    assert!(dropped["error"].as_str().unwrap().contains("dropped"));
}

#[test]
fn a_rollback_while_confirming_fails_the_update() {
    let config = Config::default();
    let service = json!({});
    let update = |model: &Model, at: Instant| {
        model.state_json(&config, &service, at)["nodes"][0]["update"].clone()
    };
    let mut model = Model::default();
    model.node_found("N1", Link::Wifi);
    model.node_hello("N1", [0, 9, 3], 1, 5);
    model.update_started("N1", [0, 9, 4], 2000);
    model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
    model.node_stopped("N1");
    model.node_found("N1", Link::Wifi);
    model.node_hello("N1", [0, 9, 4], 1, 5);
    let start = Instant::now();
    assert_eq!(update(&model, start)["state"], "confirming");
    assert!(model.update_running("N1", start), "no new update on trial");

    // The trial ends badly: the node restarts on the old image.
    model.node_stopped("N1");
    let later = start + Duration::from_secs(40);
    assert_eq!(update(&model, later)["state"], "confirming");
    model.node_found("N1", Link::Wifi);
    assert_eq!(
        update(
            &model,
            start + UPDATE_CONFIRM_WINDOW + Duration::from_secs(5)
        )["state"],
        "confirming",
        "back, but it hasn't said which firmware yet"
    );
    let event = model.node_hello("N1", [0, 9, 3], 1, 5);
    let why = "Rolled back: the node came back on 0.9.3, not 0.9.4. \
                   It may not have confirmed the new firmware in time.";
    assert_eq!(event, Some(UpdateEvent::RolledBack(why.into())));
    let failed = update(&model, later);
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["error"], why);
    assert!(!model.update_running("N1", later));
}

#[test]
fn confirming_ends_done_or_gives_up_on_a_node_that_went_away() {
    let config = Config::default();
    let service = json!({});
    let update = |model: &Model, at: Instant| {
        model.state_json(&config, &service, at)["nodes"][0]["update"].clone()
    };
    let mut model = Model::default();
    model.node_found("N1", Link::Usb);
    model.update_started("N1", [0, 9, 4], 2000);
    model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
    model.node_hello("N1", [0, 9, 4], 1, 5);
    let start = Instant::now();

    // Gone before the window ended, and not back.
    model.node_stopped("N1");
    let after = start + UPDATE_CONFIRM_WINDOW + Duration::from_secs(1);
    assert_eq!(update(&model, after)["state"], "confirming");
    let gave_up = after + UPDATE_RESTART_TIMEOUT;
    assert_eq!(update(&model, gave_up)["state"], "failed");
    assert!(update(&model, gave_up)["error"]
        .as_str()
        .unwrap()
        .contains("went offline while confirming"));
    // It comes back later on the new firmware: that counts.
    let long_ago = Instant::now()
        .checked_sub(UPDATE_CONFIRM_WINDOW + Duration::from_secs(1))
        .unwrap();
    model.update_phase("N1", UpdatePhase::Confirming(long_ago));
    model.node_found("N1", Link::Usb);
    assert_eq!(
        model.node_hello("N1", [0, 9, 4], 1, 5),
        Some(UpdateEvent::Done)
    );
    assert_eq!(update(&model, start)["state"], "done");

    // Kept through the window, then unplugged: done for good, even if
    // it comes back on something else (flashed by hand).
    model.update_started("N1", [0, 9, 5], 2000);
    model.update_phase("N1", UpdatePhase::Restarting(Instant::now()));
    model.node_hello("N1", [0, 9, 5], 1, 5);
    model.update_phase("N1", UpdatePhase::Confirming(long_ago));
    model.node_stopped("N1");
    model.node_found("N1", Link::Usb);
    assert_eq!(model.node_hello("N1", [0, 9, 3], 1, 5), None);
    assert_eq!(update(&model, Instant::now())["state"], "done");
}

#[test]
fn bluetooth_follows_the_owner_once_per_disagreement() {
    let mut config = Config::default();
    let service = json!({});
    let mut model = Model::default();
    let bluetooth = |model: &Model, config: &Config| {
        model.state_json(config, &service, Instant::now())["nodes"][0]["bluetooth"].clone()
    };
    model.node_found("N1", Link::Usb);
    assert_eq!(
        bluetooth(&model, &config),
        json!({"enabled": null, "wanted": true, "supported": null})
    );
    assert_eq!(
        model.state_json(&config, &service, Instant::now())["features"]["node_bluetooth"],
        true
    );
    assert!(!model.bluetooth_reachable("N1"), "firmware not known yet");
    model.node_hello("N1", [0, 9, 2], 1, 5);
    assert!(model.bluetooth_reachable("N1"));
    assert!(!model.node_bluetooth_state("N1", true, true), "agrees");
    assert_eq!(
        bluetooth(&model, &config),
        json!({"enabled": true, "wanted": true, "supported": true})
    );

    // The owner turns it off while the node is away; it comes back on.
    config.set_node_bluetooth("N1", false);
    model.node_stopped("N1");
    assert!(!model.bluetooth_reachable("N1"));
    assert_eq!(
        bluetooth(&model, &config),
        json!({"enabled": true, "wanted": false, "supported": true}),
        "last known while away"
    );
    model.node_found("N1", Link::Wifi);
    model.node_hello("N1", [0, 9, 2], 1, 5);
    assert!(model.node_bluetooth_state("N1", true, false), "send SET 0");
    assert!(
        !model.node_bluetooth_state("N1", true, false),
        "not again for the same disagreement"
    );
    assert!(!model.node_bluetooth_state("N1", false, false));
    assert_eq!(bluetooth(&model, &config)["enabled"], false);
    // The console turns it on: a new disagreement, one SET.
    assert!(model.node_bluetooth_state("N1", true, false));
    assert!(!model.node_bluetooth_state("N1", true, false));
    // A reconnect retries once more.
    model.node_stopped("N1");
    model.node_found("N1", Link::Wifi);
    model.node_hello("N1", [0, 9, 2], 1, 5);
    assert!(model.node_bluetooth_state("N1", true, false));

    // The window's own SET counts as sent.
    model.node_bluetooth_state("N1", false, false);
    model.bluetooth_asked("N1", true);
    assert!(!model.node_bluetooth_state("N1", false, true));

    // A refusal or old firmware: unsupported, no state.
    model.node_bluetooth_refused("N1");
    assert_eq!(model.bluetooth_supported("N1"), Some(false));
    assert_eq!(bluetooth(&model, &config)["enabled"], Value::Null);
    model.node_hello("N1", [0, 9, 1], 1, 5);
    assert_eq!(
        bluetooth(&model, &config),
        json!({"enabled": null, "wanted": false, "supported": false})
    );
    assert!(!model.bluetooth_reachable("N1"));
    assert_eq!(
        model.node_bluetooth_json("N9", &config),
        json!({"enabled": null, "wanted": true, "supported": null}),
        "an unseen node"
    );
}
