use super::*;

#[test]
fn notifications_are_off_by_kind_and_a_word_from_before_reads_as_off() {
    assert_eq!(
        Settings::default().general.notifications,
        Notifications::default()
    );
    assert!(!Notifications::default().on);
    let old: Config = toml::from_str("[general]\nnotifications = \"connections\"\n").unwrap();
    assert_eq!(old.settings.general.notifications, Notifications::default());
    let new: Config =
        toml::from_str("[general.notifications]\non = true\nbattery = true\n").unwrap();
    let n = new.settings.general.notifications;
    assert!(n.on && n.battery && !n.connections);
    assert!(toml::from_str::<Config>("[general.notifications]\nloud = true\n").is_err());
}
use serde_json::json;
use std::fs;

#[test]
fn defaults_survive_a_round_trip_through_toml() {
    let mut config = Config::default();
    config
        .devices
        .insert("AA:BB:CC:DD:EE:FF".into(), DeviceSettings::default());
    config.nodes.insert(
        "2307".into(),
        NodeSettings {
            name: Some("Living room".into()),
            bluetooth: true,
            signal_offset_db: -6,
            home: Some("RC0000000000000B".into()),
            room: Some("0000000a".into()),
        },
    );
    config.nodes.insert(
        "2308".into(),
        NodeSettings {
            name: None,
            bluetooth: false,
            signal_offset_db: 0,
            home: None,
            room: None,
        },
    );
    let text = toml::to_string_pretty(&config).unwrap();
    assert_eq!(Config::from_toml(&text).unwrap(), config);
}

#[test]
fn soloing_a_node_overrides_the_others_until_one_is_switched() {
    let mut config = Config::default();
    config.set_node_bluetooth("A", false);
    let on = |c: &Config| ["A", "B", "C"].map(|n| c.node_bluetooth(n));
    config.solo = "A".into();
    assert_eq!(on(&config), [true, false, false]);
    config.solo = "B".into();
    assert_eq!(on(&config), [false, true, false], "one at a time");
    let text = toml::to_string_pretty(&config).unwrap();
    assert_eq!(Config::from_toml(&text).unwrap(), config);
    let mut ended = config.clone();
    ended.solo.clear();
    assert_eq!(on(&ended), [false, true, true], "as before the first");
    config.set_node_bluetooth("C", false);
    assert_eq!(on(&config), [false, true, false], "that, and C is off");
    assert!(config.solo.is_empty());
    config.solo = "B".into();
    assert!(config.forget_node("B"));
    assert!(config.node_bluetooth("D"), "its node is gone");
}

#[test]
fn node_bluetooth_is_on_unless_turned_off() {
    let mut config = Config::default();
    assert!(config.node_bluetooth("N1"));
    config.set_node_bluetooth("N1", false);
    assert!(!config.node_bluetooth("N1"));
    let text = toml::to_string_pretty(&config).unwrap();
    assert!(text.contains("bluetooth = false"), "{text}");
    assert!(!Config::from_toml(&text).unwrap().node_bluetooth("N1"));
    config.set_node_bluetooth("N1", true);
    assert!(config.nodes.is_empty(), "nothing left to keep");
    assert!(!toml::to_string_pretty(&config)
        .unwrap()
        .contains("bluetooth"));

    config.nodes.insert(
        "N2".into(),
        NodeSettings {
            name: Some("Hall".into()),
            ..NodeSettings::default()
        },
    );
    config.set_node_bluetooth("N2", false);
    config.set_node_bluetooth("N2", true);
    assert_eq!(config.node_name("N2").as_deref(), Some("Hall"), "name kept");
    let old = Config::from_toml("[nodes.N3]\nname = \"Den\"\n").unwrap();
    assert!(old.node_bluetooth("N3"), "files from before default to on");
}

#[test]
fn node_names_and_corrections_are_kept_and_dropped_when_default() {
    let mut config = Config::default();
    config.set_node_name("N1", Some("  Kitchen "));
    config.set_node_signal_offset("N1", 4);
    assert_eq!(config.node_name("N1").as_deref(), Some("Kitchen"));
    let text = toml::to_string_pretty(&config).unwrap();
    assert!(text.contains("signal_offset_db = 4"), "{text}");
    assert_eq!(Config::from_toml(&text).unwrap(), config);
    config.set_node_name("N1", Some(" "));
    assert_eq!(config.node_name("N1"), None);
    config.set_node_signal_offset("N1", 0);
    assert!(config.nodes.is_empty(), "nothing left to keep");
}

#[test]
fn a_partial_file_fills_in_defaults() {
    let config = Config::from_toml("[general]\ntheme = \"light\"\n").unwrap();
    assert_eq!(config.settings.general.theme, "light");
    assert_eq!(config.settings.players.slots, 4);
}

#[test]
fn a_bad_file_is_refused() {
    assert!(Config::from_toml("[general]\ntheme = \"purple\"\n").is_err());
    assert!(Config::from_toml("[general]\ncolour = 1\n").is_err());
}

#[test]
fn settings_patches_merge_and_say_when_they_apply() {
    let mut config = Config::default();
    let applies = config
        .patch_settings(&json!({"general": {"theme": "light"}}))
        .unwrap();
    assert_eq!(applies, Applies::Now);
    assert_eq!(config.settings.general.theme, "light");
    assert!(config.settings.general.autostart, "other fields untouched");

    let applies = config
        .patch_settings(&json!({"advanced": {"passthrough": ["054C:0CE6"]}}))
        .unwrap();
    assert_eq!(applies, Applies::Now, "affected devices are rebuilt");
    assert_eq!(
        config
            .patch_settings(&json!({"advanced": {"read_reports": true}}))
            .unwrap(),
        Applies::Conn
    );
    assert_eq!(
        config
            .patch_settings(
                &json!({"controllers": {"presentation": "xbox360", "joycon": "single"}})
            )
            .unwrap(),
        Applies::Now
    );
    assert_eq!(config.passthrough_ids(), vec![(0x054C, 0x0CE6)]);

    for used in [
        json!({"access": {"roles": {"admins": ["ana"]}}}),
        json!({"advanced": {"tray_only": false}}),
        json!({"pairing": {"scan_seconds": 40, "search_node": ""}}),
        json!({"general": {"notifications": {"on": true}}}),
        json!({"controllers": {"battery_warning": 10}}),
    ] {
        let applies = config.patch_settings(&used).unwrap();
        assert_eq!(applies, Applies::Now, "{used}");
    }

    let applies = config
        .patch_settings(&json!({"roaming": {"margin_db": 8, "handoff": true}}))
        .unwrap();
    assert_eq!(applies, Applies::Now, "room choosing uses it at once");
    let applies = config
        .patch_settings(&json!({"roaming": {"check_ms": 2000}}))
        .unwrap();
    assert_eq!(applies, Applies::Stored, "the firmware measures for 1.5 s");

    let applies = config
        .patch_settings(&json!({"network": {"wifi_nodes": true, "port": 47131}}))
        .unwrap();
    assert_eq!(applies, Applies::Now);
    let applies = config
        .patch_settings(&json!({"network": {"wifi_nodes": false, "discovery": "manual"}}))
        .unwrap();
    assert_eq!(
        applies,
        Applies::Now,
        "the discovery beacon starts or stops at once"
    );
    let applies = config
        .patch_settings(&json!({"pairing": {"bootsel_pairing": false, "unknown": "ask"}}))
        .unwrap();
    assert_eq!(applies, Applies::Now, "sent to the nodes at once");
    let applies = config
        .patch_settings(&json!({"controllers": {"deadzone": 10, "rumble": 50,
                "nintendo_layout": "label", "idle_minutes": 30}}))
        .unwrap();
    assert_eq!(applies, Applies::Now, "tuning is applied in place");
    let applies = config
        .patch_settings(
            &json!({"advanced": {"log_detail": "detailed", "keep_logs_days": 0},
                "network": {"latency_warn_ms": 5}}),
        )
        .unwrap();
    assert_eq!(applies, Applies::Now);
}

#[test]
fn the_update_check_applies_at_once_and_needs_https() {
    let mut config = Config::default();
    let applies = config
        .patch_settings(&json!({"general": {"check_updates": false},
                "advanced": {"update_url": "https://example.com/blueteeth/latest.json"}}))
        .unwrap();
    assert_eq!(applies, Applies::Now);
    assert!(config
        .patch_settings(&json!({"advanced": {"update_url": "http://example.com/x"}}))
        .is_err());
    assert!(config
        .patch_settings(&json!({"advanced": {"update_url": ""}}))
        .is_ok());
}

#[test]
fn developer_mode_is_off_and_its_link_is_https() {
    let mut config = Config::default();
    let saved = serde_json::to_value(&config.settings).unwrap();
    // An older version can't read them, so they aren't there while off.
    assert_eq!(saved["advanced"].get("developer"), None);
    assert_eq!(saved["advanced"].get("progress_url"), None);
    config
        .patch_settings(&json!({"advanced":
                {"developer": true, "progress_url": "https://example.com/p"}}))
        .unwrap();
    assert!(config.settings.advanced.developer);
    assert!(config
        .patch_settings(&json!({"advanced": {"progress_url": "javascript:x"}}))
        .is_err());
    config
        .patch_settings(&json!({"advanced": {"developer": false, "progress_url": ""}}))
        .unwrap();
    assert_eq!(serde_json::to_value(&config.settings).unwrap(), saved);
}

#[test]
fn ports_apply_at_restart_and_must_not_clash() {
    let mut config = Config::default();
    let applies = config
        .patch_settings(&json!({"advanced": {"usbip_port": 3250, "window_port": 47900}}))
        .unwrap();
    assert_eq!(applies, Applies::Restart);
    assert_eq!(
        serde_json::to_value(Applies::Restart).unwrap(),
        json!("service_restart")
    );
    assert_eq!(config.settings.advanced.usbip_port, 3250);
    let before = config.clone();
    for patch in [
        json!({"advanced": {"usbip_port": 80}}),
        json!({"advanced": {"window_port": 1023}}),
        json!({"advanced": {"window_port": 65_535}}),
        json!({"advanced": {"usbip_port": 47900}}),
        json!({"advanced": {"usbip_port": 47901}}),
        json!({"advanced": {"usbip_port": 47130}}),
        json!({"advanced": {"window_port": 47129}}),
        json!({"network": {"port": 47900}}),
    ] {
        assert!(config.patch_settings(&patch).is_err(), "{patch}");
    }
    assert_eq!(config, before);
}

#[test]
fn tuning_takes_each_devices_own_values_over_the_defaults() {
    let mut config = Config::default();
    let me = "AA:BB:CC:DD:EE:FF";
    let touch = config.tuning(me, "").touch; // its own test follows
    assert_eq!(
        config.tuning(me, ""),
        Tuning {
            deadzone: 0,
            rumble: 100,
            by_label: true,
            console_by_label: true,
            idle_minutes: 15,
            touch,
            ..Tuning::default()
        }
    );
    config
        .patch_settings(&json!({"controllers": {"deadzone": 8, "nintendo_layout": "position"}}))
        .unwrap();
    config
        .patch_device(me, &json!({"rumble": 40, "idle_minutes": 0}))
        .unwrap();
    assert_eq!(
        config.tuning(me, ""),
        Tuning {
            deadzone: 8,
            rumble: 40,
            by_label: false,
            idle_minutes: 0,
            touch,
            ..Tuning::default()
        }
    );
    assert_eq!(config.tuning("11:22:33:44:55:66", "").rumble, 100);
    assert!(!config.tuning(me, "").by_label);
}

#[test]
fn a_touchpad_is_a_mouse_or_a_stick_until_told_otherwise() {
    let mut config = Config::default();
    let me = "AA:BB:CC:DD:EE:FF";
    let touch = |config: &Config| {
        let touch = config.tuning(me, "").touch;
        (touch.computer, touch.console, touch.stick)
    };
    assert_eq!(touch(&config), (Use::Mouse, Use::Stick, 50));
    config
        .patch_settings(&json!({"controllers": {"touchpad": {"console": "corners",
                "glide": 15, "sensitivity": {"stick": 80}, "corners": {"top_right": "RT"}}}}))
        .unwrap();
    config
        .patch_device(me, &json!({"touchpad": "swipes"}))
        .unwrap();
    assert_eq!(touch(&config), (Use::Swipes, Use::Corners, 80));
    assert_eq!(config.tuning(me, "").touch.mouse, 50, "its own");
    assert_eq!(config.tuning(me, "").touch.glide, 15);
    let corners = config.tuning(me, "").touch.corners;
    assert_eq!(
        corners.map(Some),
        ["Back", "RT", "Back", "Share"].map(Target::of_name)
    );
    config
        .patch_device(me, &json!({"touchpad": null, "touchpad_console": "off"}))
        .unwrap();
    assert_eq!(touch(&config), (Use::Mouse, Use::Off, 80));
    let text = toml::to_string_pretty(&config).unwrap();
    assert_eq!(Config::from_toml(&text).unwrap(), config);
    for bad in [
        json!({"console": "mouse"}),
        json!({"sensitivity": {"mouse": 0}}),
        json!({"sensitivity": {"stick": 105}}),
        json!({"sensitivity": {"swipes": 52}}),
        json!({"sensitivity": {"corners": 50}}),
        json!({"glide": 45}),
        json!({"glide": 12}),
        json!({"swipes": {"up": "Q"}}),
        json!({"corners": {"middle": "A"}}),
    ] {
        let patch = json!({"controllers": {"touchpad": bad}});
        assert!(config.patch_settings(&patch).is_err(), "{patch}");
    }
    // As 0.9.8-dev.52 wrote it.
    let old = Config::from_toml("[controllers.touchpad]\nspeed = 7\n").unwrap();
    let now = &old.settings.controllers.touchpad.sensitivity;
    assert_eq!((now.mouse, now.stick, now.swipes), (70, 70, 50));
    let bad = json!({"touchpad_console": "mouse"});
    assert!(config.patch_device(me, &bad).is_err());
}

#[test]
fn a_device_can_have_its_own_of_every_controller_default() {
    let mut config = Config::default();
    let me = "AA:BB:CC:DD:EE:FF";
    let usual = config.tuning(me, "");
    config
        .patch_device(
            me,
            &json!({"nintendo_layout": "position", "battery_warning": 10, "touchpad_own": {
                    "sensitivity": {"stick": 80}, "glide": 15, "corners": {"top_right": "RT"}}}),
        )
        .unwrap();
    config
        .patch_device(
            me,
            &json!({"touchpad_own": {"sensitivity": {"mouse": 30}, "swipes": {"up": "A"}}}),
        )
        .unwrap();
    let own = config.tuning(me, "");
    assert!(usual.by_label && !own.by_label && !own.console_by_label);
    let felt = (own.touch.mouse, own.touch.stick, own.touch.swipe);
    assert_eq!((felt, own.touch.glide), ((30, 80, 50), 15));
    assert_eq!(
        own.touch.corners.map(Some),
        ["Back", "RT", "Back", "Share"].map(Target::of_name)
    );
    assert_eq!(Target::of_name("A"), Some(own.touch.swipes[0]));
    let other = config.tuning("11:22:33:44:55:66", "");
    assert_eq!(other, usual);
    let text = toml::to_string_pretty(&config).unwrap();
    assert_eq!(Config::from_toml(&text).unwrap(), config);
    for bad in [
        json!({"battery_warning": 51}),
        json!({"nintendo_layout": "sideways"}),
        json!({"touchpad_own": {"glide": 7}}),
        json!({"touchpad_own": {"sensitivity": {"mouse": 0}}}),
        json!({"touchpad_own": {"corners": {"middle": "A"}}}),
    ] {
        assert!(config.patch_device(me, &bad).is_err(), "{bad}");
    }
    // Back to the defaults, one by one.
    config
        .patch_device(
            me,
            &json!({"nintendo_layout": null, "battery_warning": null, "touchpad_own": {
                    "sensitivity": {"stick": null, "mouse": null}, "glide": null,
                    "corners": {"top_right": ""}, "swipes": {"up": ""}}}),
        )
        .unwrap();
    assert_eq!(config.tuning(me, ""), usual);
    let text = toml::to_string_pretty(&config).unwrap();
    assert!(!text.contains("touchpad_own"), "{text}");
}

#[test]
fn device_tuning_overrides_are_optional_and_checked() {
    let mut config = Config::default();
    let me = "AA:BB:CC:DD:EE:FF";
    let (set, _) = config
        .patch_device(me, &json!({"deadzone": 12, "rumble": 0, "idle_minutes": 5}))
        .unwrap();
    assert_eq!(
        (set.deadzone, set.rumble, set.idle_minutes),
        (Some(12), Some(0), Some(5))
    );
    let text = toml::to_string_pretty(&config).unwrap();
    assert!(text.contains("deadzone = 12"), "{text}");
    assert_eq!(Config::from_toml(&text).unwrap(), config);
    let (set, _) = config.patch_device(me, &json!({"deadzone": null})).unwrap();
    assert_eq!(set.deadzone, None, "back to the default");
    for bad in [
        json!({"deadzone": 31}),
        json!({"rumble": 101}),
        json!({"idle_minutes": 121}),
    ] {
        assert!(config.patch_device(me, &bad).is_err(), "{bad}");
    }
    let mut plain = Config::default();
    plain.patch_device(me, &json!({"name": "Pad"})).unwrap();
    let text = toml::to_string(&plain).unwrap();
    let device = &text[text.find("[devices.").unwrap()..];
    for key in ["deadzone", "rumble", "idle_minutes"] {
        assert!(
            !device.contains(key),
            "unset overrides aren't written: {device}"
        );
    }
}

#[test]
fn bad_settings_patches_change_nothing() {
    let mut config = Config::default();
    let before = config.clone();
    for patch in [
        json!({"general": {"theme": "purple"}}),
        json!({"general": {"update_channel": "beta"}}),
        json!({"general": {"colour": "red"}}),
        json!({"players": {"slots": 0}}),
        json!({"players": {"slots": "four"}}),
        json!({"advanced": {"passthrough": ["nope"]}}),
        json!({"roaming": {"window_ms": 501}}),
        json!({"roaming": {"weak_wait_ms": 3001}}),
        json!({"roaming": {"weak_wait_dbm": -39}}),
        json!({"roaming": {"margin_db": 21}}),
        json!({"roaming": {"weak_dbm": 1}}),
        json!({"roaming": {"deny_s": 0}}),
        json!({"roaming": {"handoff_dbm": 0}}),
        json!({"roaming": {"handoff_s": 61}}),
        json!({"roaming": {"grace_s": 31}}),
        json!("theme"),
    ] {
        assert!(config.patch_settings(&patch).is_err(), "{patch}");
    }
    assert_eq!(config, before);
}

#[test]
fn roles_come_from_accounts_and_groups() {
    use crate::access::Role;
    use crate::oidc::allowed;
    let groups = vec!["family".to_owned()];
    let none = Roles::default();
    assert_eq!(
        none.role_for(&|l| allowed(l, "kid", &[])),
        Role::Admin,
        "as before"
    );
    assert!(!none.names_groups());
    let roles = Roles {
        admins: vec!["me@example.com".into()],
        operators: vec!["group:family".into()],
    };
    assert!(roles.names_groups());
    assert_eq!(
        roles.role_for(&|l| allowed(l, "ME@example.com", &[])),
        Role::Admin
    );
    assert_eq!(
        roles.role_for(&|l| allowed(l, "ana", &groups)),
        Role::Operator
    );
    assert_eq!(
        roles.role_for(&|l| allowed(l, "guest", &[])),
        Role::ReadOnly
    );
    // An LDAP group by its DN's first value, as "who may sign in" matches it.
    let dn = "uid=ana,ou=people,dc=example,dc=com";
    let ldap_groups = vec!["cn=family,ou=groups,dc=example,dc=com".to_owned()];
    assert_eq!(
        roles.role_for(&|l| crate::ldap::allowed(l, "ana", dn, &ldap_groups)),
        Role::Operator
    );
    let mut config = Config::default();
    assert!(config
        .patch_settings(&json!({"access": {"roles": {"admins": [""]}}}))
        .is_err());
    assert!(config
        .patch_settings(&json!({"access": {"roles": {"operators": ["group:family"]}}}))
        .is_ok());
}

#[test]
fn a_device_has_an_icon_and_a_colour() {
    let mut config = Config::default();
    let (pad, _) = config
        .patch_device("A", &json!({"icon": "rocket", "color": "#3B82F6"}))
        .unwrap();
    assert_eq!(
        (pad.icon.as_str(), pad.color.as_str()),
        ("rocket", "#3b82f6")
    );
    assert!(config.patch_device("A", &json!({"icon": "nope"})).is_err());
    assert!(config.patch_device("A", &json!({"color": "blue"})).is_err());
    assert!(config
        .patch_device("A", &json!({"color": "#12345"}))
        .is_err());
    let (pad, _) = config
        .patch_device("A", &json!({"icon": "auto", "color": ""}))
        .unwrap();
    assert_eq!(pad, DeviceSettings::default());
    // Every icon has a Material Design name for Home Assistant.
    assert!(DEVICE_ICONS.iter().all(|(_, mdi)| mdi.starts_with("mdi:")));
    assert_eq!(device_icon_mdi("cat"), Some("mdi:cat"));
    let written = serde_json::to_value(DeviceSettings::default()).unwrap();
    assert!(written.get("icon").is_none() && written.get("color").is_none());
}

#[test]
fn player_numbers_can_differ_on_a_computer() {
    const DEN: &str = "RC00000000000001";
    const DESK: &str = "RC00000000000002";
    let mut config = Config::default();
    config.patch_device("A", &json!({"player": "1"})).unwrap();
    config.patch_device("B", &json!({"player": "2"})).unwrap();
    // B is player 1 in the den only: A loses the number there.
    config
        .patch_device("B", &json!({"player_on": {DEN: "1"}}))
        .unwrap();
    let pins = |config: &Config, on: &str| config.player_rules(on).pins;
    assert_eq!(pins(&config, DEN), [("B".to_owned(), 1)].into());
    assert_eq!(
        pins(&config, DESK),
        [("A".to_owned(), 1), ("B".to_owned(), 2)].into()
    );
    // A number for every computer gives way to one chosen for this one.
    config.patch_device("C", &json!({"player": "1"})).unwrap();
    assert_eq!(pins(&config, DEN), [("B".to_owned(), 1)].into());
    assert_eq!(pins(&config, DESK)["C"], 1);
    config
        .patch_device("B", &json!({"player_on": {DEN: ""}}))
        .unwrap();
    assert!(
        config.device("B").player_on.is_empty(),
        "as elsewhere again"
    );
    assert!(config
        .patch_device("B", &json!({"player_on": {DEN: "9"}}))
        .is_err());
    assert!(config.forget_computer(DEN));
    assert!(config.device("A").player_on.is_empty());
}

#[test]
fn a_devices_room_must_be_one_there_is() {
    let mut config = Config::default();
    config.rooms.insert("0000000a".into(), Room::default());
    assert!(config
        .patch_device("A", &json!({"room": "nowhere"}))
        .is_err());
    assert!(config.devices.is_empty());
    config
        .patch_device("A", &json!({"room": "0000000a"}))
        .unwrap();
    config.rooms.clear();
    config.patch_device("A", &json!({"rumble": 40})).unwrap();
    config.patch_device("A", &json!({"room": ""})).unwrap();
    assert_eq!(config.device("A").room, None);
}

#[test]
fn a_forgotten_device_doesnt_keep_what_an_automation_did() {
    const TV: &str = "RC00000000000002";
    let mut config = Config::default();
    let swap = json!({"name": "Swap", "buttons": {"A": "B"}});
    config.patch_button_profile("0000000b", &swap).unwrap();
    let moved = json!({"computer": TV, "buttons_now": "0000000b"});
    config.patch_device("A", &moved).unwrap();
    let before = json!({"computer": "default", "by": "0000000c", "to": TV});
    let before: PlayedBefore = serde_json::from_value(before).unwrap();
    config.played_before.insert("A".into(), before);
    // One that puts nothing back moved it for good.
    let mut stays = config.clone();
    stays.forget_device("A", false, None);
    assert_eq!(stays.forgotten["A"].computer, TV);
    let back = json!({"back": [{"what": "buttons", "about": "A", "was": "", "set": "0000000b"}]});
    let active: Active = serde_json::from_value(back).unwrap();
    config.automations_active.insert("0000000c".into(), active);
    config.forget_device("A", false, None);
    assert!(config.restore_device("A"));
    assert_eq!(config.devices["A"].computer, "default");
    assert_eq!(config.devices["A"].buttons_now, "");
}

#[test]
fn forgotten_devices_come_back_as_they_were() {
    let mut config = Config::default();
    config
        .patch_device(
            "A",
            &json!({"name": "Ana's pad", "player": "2", "icon": "cat"}),
        )
        .unwrap();
    assert!(config.forget_device("A", false, Some("DualSense")));
    assert!(!config.devices.contains_key("A"));
    assert_eq!(config.forgotten["A"].name.as_deref(), Some("Ana's pad"));
    // Player 2 was taken while it was gone: it comes back on Auto.
    config.patch_device("B", &json!({"player": "2"})).unwrap();
    assert!(config.restore_device("A"));
    let back = config.device("A");
    assert_eq!(
        (back.name.as_deref(), back.icon.as_str()),
        (Some("Ana's pad"), "cat")
    );
    assert_eq!(back.player, "auto");
    assert!(config.forgotten.is_empty());
    assert!(!config.restore_device("A"), "nothing kept now");

    // Set again before it came back: that stays, the rest comes back.
    assert!(config.forget_device("A", false, None));
    let since = json!({"name": "New name", "player": "3"});
    config.patch_device("A", &since).unwrap();
    assert!(config.restore_device("A"));
    let back = config.device("A");
    assert_eq!(
        (back.name.as_deref(), back.icon.as_str(), &back.player[..]),
        (Some("New name"), "cat", "3")
    );
    config.devices.remove("A");
    config.patch_device("A", &json!({"icon": "cat"})).unwrap();

    // Completely: nothing kept, and what was kept before goes too.
    assert!(config.forget_device("A", false, None));
    assert!(config.forget_device("A", true, None));
    assert!(config.forgotten.is_empty() && !config.devices.contains_key("A"));
    // A device with no settings of its own keeps the name it gives.
    assert!(config.forget_device("C", false, Some("Xbox Wireless Controller")));
    assert_eq!(
        config.forgotten["C"].name.as_deref(),
        Some("Xbox Wireless Controller")
    );
    assert!(!config.forget_device("D", false, None), "nothing to keep");
}

#[test]
fn device_patches_check_values_and_move_player_numbers() {
    let mut config = Config::default();
    let (a, _) = config.patch_device("A", &json!({"player": "1"})).unwrap();
    assert_eq!(a.player, "1");
    let (_, applies) = config.patch_device("B", &json!({"player": "1"})).unwrap();
    assert_eq!(applies, Applies::Now);
    assert_eq!(config.device("A").player, "auto", "B took player 1");

    let (named, applies) = config
        .patch_device("A", &json!({"name": "Desk pad"}))
        .unwrap();
    assert_eq!(named.name.as_deref(), Some("Desk pad"));
    assert_eq!(applies, Applies::Now);
    let (_, applies) = config
        .patch_device("A", &json!({"presentation": "xbox360", "joycon": "single"}))
        .unwrap();
    assert_eq!(
        applies,
        Applies::Now,
        "a connected device is rebuilt at once"
    );
    let (cleared, _) = config.patch_device("A", &json!({"name": "  "})).unwrap();
    assert_eq!(cleared.name, None);

    assert!(config.patch_device("A", &json!({"player": "9"})).is_err());
    assert!(config
        .patch_device("A", &json!({"presentation": "ps5"}))
        .is_err());
    assert!(config
        .patch_device("A", &json!({"name": "a\u{7}b"}))
        .is_err());
    assert!(config.patch_device("A", &json!({"colour": "red"})).is_err());
}

#[test]
fn a_quick_switch_is_checked_and_written_one_way() {
    let mut config = Config::default();
    let good = json!({
        "name": " Desk ", "devices": ["28:cd:c1:00:00:a1"], "device": "28:CD:C1:00:00:A2",
        "buttons": ["key:E0", "key:39"], "hold_ms": 800,
        "computers": ["RC00000000000002", "RC00000000000001"],
    });
    config.patch_quick_switch("0000000a", &good).unwrap();
    let kept = &config.quick_switches["0000000a"];
    assert_eq!(kept.name, "Desk");
    assert_eq!(kept.devices, ["28:CD:C1:00:00:A1"]);
    assert_eq!(kept.buttons, ["key:39", "key:E0"]);
    assert_eq!(
        kept.computers[0], "RC00000000000002",
        "in the owner's order"
    );
    assert!(kept.complete());
    let text = toml::to_string(&config).unwrap();
    assert_eq!(Config::from_toml(&text).unwrap(), config);
    assert!(!toml::to_string(&Config::default())
        .unwrap()
        .contains("quick_switches"));

    let one = "28:CD:C1:00:00:A1";
    for wrong in [
        json!({"name": "  "}),
        json!({"name": "x".repeat(65)}),
        json!({"devices": []}),
        json!({"devices": [one, one]}),
        json!({"devices": ["pad"]}),
        json!({"device": ""}),
        json!({"buttons": []}),
        json!({"buttons": ["key:39", "key:39"]}),
        json!({"buttons": ["key:nope"]}),
        json!({"buttons": ["pad:A", "pad:B", "pad:X", "pad:Y", "pad:LB"]}),
        json!({"hold_ms": 5001}),
        json!({"computers": ["RC00000000000001"]}),
        json!({"computers": ["this", "RC00000000000001"]}),
        json!({"colour": "red"}),
    ] {
        let before = config.clone();
        assert!(
            config.patch_quick_switch("0000000a", &wrong).is_err(),
            "{wrong}"
        );
        assert_eq!(config, before);
    }
    // On any device of a kind, moving itself or a kind.
    let any = json!({"name": "Any", "device_match": "maker:054C",
                         "device_except": ["28:cd:c1:00:00:a2"], "buttons": ["pad:LB", "pad:RB"]});
    config.patch_quick_switch("0000000b", &any).unwrap();
    let kept = &config.quick_switches["0000000b"];
    assert_eq!(kept.device_match, "maker:sony");
    assert!(kept.complete());
    let sony = Traits::new("Pad", crate::hid_kind::Kind::Controller, 0x054C);
    assert!(kept.pressed_on("28:CD:C1:00:00:A1", &sony));
    assert!(!kept.pressed_on("28:CD:C1:00:00:A2", &sony), "left out");
    assert!(!kept.moves_kind("28:CD:C1:00:00:A1", &sony));
    let text = toml::to_string(&config).unwrap();
    assert_eq!(Config::from_toml(&text).unwrap(), config);
    for wrong in [
        json!({"device_match": ""}), // then what is it pressed on?
        json!({"device_match": "type:toaster"}),
        json!({"device": "28:CD:C1:00:00:A1"}),
        json!({"device_except": ["pad"]}),
        json!({"devices_except": ["28:CD:C1:00:00:A1"]}),
        json!({"devices_match": "type:mouse", "devices": ["28:CD:C1:00:00:A1"]}),
    ] {
        let before = config.clone();
        assert!(
            config.patch_quick_switch("0000000b", &wrong).is_err(),
            "{wrong}"
        );
        assert_eq!(config, before);
    }
    let kind = json!({"devices_match": "type:controller"});
    config.patch_quick_switch("0000000b", &kind).unwrap();
    assert!(config.quick_switches["0000000b"].moves_kind("28:CD:C1:00:00:A2", &sony));
    config.quick_switches.remove("0000000b");

    // A computer that left is taken out of the lists.
    assert!(config.forget_computer("RC00000000000002"));
    let left = &config.quick_switches["0000000a"];
    assert_eq!(left.computers, ["RC00000000000001"]);
}

#[test]
fn a_joycon_partner_is_an_address_other_than_its_own() {
    let mut config = Config::default();
    let me = "58:2F:40:00:00:D3";
    let (set, applies) = config
        .patch_device(me, &json!({"joycon_partner": "98:b6:e9:00:00:02"}))
        .unwrap();
    assert_eq!(set.joycon_partner, "98:B6:E9:00:00:02", "kept in capitals");
    assert_eq!(applies, Applies::Now, "re-paired at once");
    let before = config.clone();
    for bad in ["98:B6:E9:00:00", "nearest", "58:2f:40:00:00:d3", me] {
        assert!(
            config
                .patch_device(me, &json!({"joycon_partner": bad}))
                .is_err(),
            "{bad}"
        );
    }
    assert_eq!(config, before);
    let (auto, _) = config
        .patch_device(me, &json!({"joycon_partner": ""}))
        .unwrap();
    assert_eq!(auto.joycon_partner, "", "automatic");
    // A file naming the Joy-Con itself is refused too.
    let text = format!("[devices.\"{me}\"]\njoycon_partner = \"{me}\"\n");
    assert!(Config::from_toml(&text).is_err());
    // Automatic isn't written.
    assert!(!toml::to_string(&config).unwrap().contains("joycon_partner"));
}

#[test]
fn unknown_devices_take_the_global_defaults() {
    let mut config = Config::default();
    config
        .patch_settings(&json!({"controllers": {"joycon": "single"}}))
        .unwrap();
    assert_eq!(config.device("X").joycon, "single");
}

#[test]
fn files_are_saved_and_loaded() {
    let dir = std::env::temp_dir().join(format!("blueteeth-settings-{}", std::process::id()));
    let path = dir.join("config.toml");
    assert_eq!(
        Config::load(&path).unwrap(),
        Config::default(),
        "missing file"
    );
    let mut config = Config::default();
    config
        .patch_settings(&json!({"general": {"theme": "system"}}))
        .unwrap();
    config.save(&path).unwrap();
    assert_eq!(Config::load(&path).unwrap(), config);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_newer_versions_file_costs_only_what_isnt_known() {
    let text = r##"
from_later = 1
[general]
theme = "light"
colour = 1
[controllers]
rumble = 200
deadzone = 7
[access.oidc]
on = true
issuer = "https://example.com"
client_id = "blueteeth"
[advanced]
usbip_port = 47800
window_port = 50000
[later]
on = true
[devices."AA:00:00:00:00:01"]
name = "Pad"
player = "12"
aura = { on = true }
"##;
    assert!(Config::from_toml(text).is_err(), "strict elsewhere");
    let (config, note) = Config::from_file(text).unwrap();
    config.check().unwrap();
    let s = &config.settings;
    assert_eq!(
        (s.general.theme.as_str(), s.controllers.deadzone),
        ("light", 7)
    );
    assert_eq!(s.controllers.rumble, Controllers::default().rumble);
    assert!(s.access.oidc.on);
    assert_eq!(
        (s.advanced.usbip_port, s.advanced.window_port),
        (47_800, 50_000)
    );
    let pad = &config.devices["AA:00:00:00:00:01"];
    assert_eq!(
        (pad.name.as_deref(), pad.player.as_str()),
        (Some("Pad"), "auto")
    );
    let mut refused = note.refused.clone();
    refused.sort();
    assert_eq!(
        refused,
        [
            "controllers/rumble",
            "devices/AA:00:00:00:00:01/aura/on",
            "devices/AA:00:00:00:00:01/player",
            "from_later",
            "general/colour",
            "later",
        ]
    );
    assert!(note.lacks("controllers/rumble") && note.lacks("controllers/joycon"));
    assert!(!note.lacks("controllers/deadzone"));
    assert!(Config::from_file("not toml").is_err());
    // Every section of this version is known.
    let all = toml::to_string(&Config::default()).unwrap();
    assert_eq!(Config::from_file(&all).unwrap().1.refused, [""; 0]);
}

#[test]
fn who_may_use_the_window_isnt_widened_by_a_limit_that_cant_be_read() {
    let text = "[network]\nlan_window = true\nblock_subnets = [{ later = 1 }]\n";
    let (config, _) = Config::from_file(text).unwrap();
    assert!(!config.settings.network.lan_window);
}

#[test]
fn a_file_says_which_version_wrote_it() {
    let dir = std::env::temp_dir().join(format!("blueteeth-written-{}", std::process::id()));
    let path = dir.join("config.toml");
    Config::default().save(&path).unwrap();
    assert_eq!(Config::load_noting(&path).unwrap().1, FileNote::default());
    // Another version's: what it doesn't say isn't known.
    let text = fs::read_to_string(&path).unwrap();
    let (_, rest) = text.split_once('\n').unwrap();
    for first in ["", "# Written by Blueteeth 0.0.1\n"] {
        fs::write(&path, format!("{first}{rest}")).unwrap();
        let note = Config::load_noting(&path).unwrap().1;
        assert!(note.lacks("controllers/player_colours/2"));
        assert!(!note.lacks("controllers/rumble"));
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn moving_by_kind_and_each_devices_choice() {
    let mut config = Config::default();
    assert_eq!(
        config.settings.roaming.handoff_kinds(),
        0x0F,
        "every kind by default"
    );
    config
        .patch_settings(&json!({"roaming": {"handoff_keyboards": false, "handoff_other": false}}))
        .unwrap();
    assert_eq!(config.settings.roaming.handoff_kinds(), 0x05);
    let me = "3C:FA:06:00:00:C2";
    assert_eq!(config.device(me).handoff, "default");
    assert!(config
        .patch_device(me, &json!({"handoff": "maybe"}))
        .is_err());
    config
        .patch_device(me, &json!({"handoff": "never"}))
        .unwrap();
    config
        .patch_device("28:CD:C1:00:00:A1", &json!({"name": "Pad"}))
        .unwrap();
    assert_eq!(
        config.handoff_choices(),
        vec![(me.to_owned(), crate::hid_kind::Choice::Never)],
        "only devices with their own choice"
    );
    let text = toml::to_string_pretty(&config).unwrap();
    assert_eq!(
        text.matches("handoff = ").count(),
        2,
        "handoff and one device's: {text}"
    );
    assert_eq!(Config::from_toml(&text).unwrap(), config);
}

#[test]
fn what_moved_away_comes_back_unless_it_was_set_otherwise_since() {
    const DESK: &str = "RC00000000000002";
    const HERE: &str = "RC00000000000001";
    let mut config = Config::default();
    let at = |computer: &str| DeviceSettings {
        computer: computer.into(),
        ..DeviceSettings::default()
    };
    config.settings.computers.default = DESK.into();
    config.devices.insert("A".into(), at(DESK));
    config.devices.insert("B".into(), at(DESK));
    config.devices.insert("C".into(), at("this"));
    let moved = config.stop_playing_on(DESK, "this");
    assert_eq!(moved.devices, ["A", "B"]);
    assert_eq!(moved.default_to, "this");
    // B was set by hand meanwhile.
    config.devices.insert("B".into(), at(HERE));
    let moved = MovedAway {
        default_to: HERE.into(),
        ..moved
    };
    let mut other_default = config.clone();
    config.play_again_on(DESK, &moved, HERE);
    assert_eq!(config.settings.computers.default, DESK);
    assert_eq!(config.devices["A"].computer, DESK);
    assert_eq!(config.devices["B"].computer, HERE);
    assert_eq!(config.devices["C"].computer, "this");
    other_default.play_again_on(DESK, &moved, "RC00000000000003");
    assert_eq!(other_default.settings.computers.default, "this");
}

#[test]
fn a_devices_buttons_on_a_tv_box_are_read_and_taken_back() {
    const PAD: &str = "AA:BB:CC:DD:EE:02";
    let mut config = Config::default();
    let mut patch = |keys: serde_json::Value| {
        let patched = config.patch_device(PAD, &serde_json::json!({ "tv_keys": keys }));
        patched.map(|(device, _)| device)
    };
    let set = patch(serde_json::json!({"pad:LB": "media:009C", "media:0221": "none"})).unwrap();
    let map = set.read_tv_keys().unwrap();
    assert_eq!(map[&Button::Pad("LB")], Some(Button::Media(0x9C)));
    assert_eq!(map[&Button::Media(0x221)], None);
    for bad in [
        serde_json::json!({"pad:Paddle": "none"}),
        serde_json::json!({"pad:A": "pad:B"}),
        serde_json::json!({"pad:A": "media:0FFF"}),
    ] {
        assert!(patch(bad).is_err());
    }
    let left = patch(serde_json::json!({"pad:LB": ""})).unwrap();
    assert_eq!(left.tv_keys.len(), 1);
}
