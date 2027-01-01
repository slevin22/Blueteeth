use super::*;
use crate::hid_kind::Kind;

const PAD: &str = "28:CD:C1:00:00:A1";
const DESK: &str = "RC00000000000001";
const TV: &str = "RC00000000000002";

fn world() -> World {
    let pc = |name: &str| Pc {
        name: name.into(),
        on: true,
        plays: true,
        programs: Some(Programs::default()),
        ..Pc::default()
    };
    let pad = Device {
        name: "Pad".into(),
        connected: true,
        room: None,
        node: None,
        plays: Some(DESK.into()),
        set_to: "default".into(),
        battery: None,
        mate: None,
        traits: Traits::new("Pad", Kind::Controller, 0),
        player: "auto".into(),
        buttons_now: String::new(),
    };
    World {
        devices: BTreeMap::from([(PAD.into(), pad)]),
        pcs: BTreeMap::from([(DESK.into(), pc("DESK-PC")), (TV.into(), pc("TV-PC"))]),
        ..World::default()
    }
}

fn game(on: bool, world: &mut World) {
    let pc = world.pcs.get_mut(TV).unwrap();
    let running = on.then(|| "game.exe".to_owned());
    pc.programs.as_mut().unwrap().running = running.into_iter().collect();
}

fn follow(more: &Value) -> BTreeMap<String, Automation> {
    let mut config = Config::default();
    let body = json!({
        "name": "Follow the game", "undo": true,
        "when": [{"kind": "program_starts", "program": "game.exe"}],
        "do": [{"kind": "play_on", "devices": ["type:controller"], "pc": "here"}],
    });
    config.patch_automation("0000000a", &body).unwrap();
    config.patch_automation("0000000a", more).unwrap();
    config.automations
}

/// A runner that has settled, and when.
fn settled(all: &BTreeMap<String, Automation>, world: &mut World) -> (Runner, Instant) {
    let (mut runner, start) = (Runner::default(), Instant::now());
    assert_eq!(runner.step(all, world, start, true), []);
    (runner, start + SETTLE)
}

#[test]
fn it_asks_first_and_a_time_out_does_nothing_unless_told_to() {
    for (choice, orders) in [("nothing", 0), ("do", 1)] {
        let all = follow(&json!({"on_time_out": choice}));
        let mut world = world();
        let (mut runner, now) = settled(&all, &mut world);
        game(true, &mut world);
        assert_eq!(runner.step(&all, &mut world, now, true), []);
        assert_eq!(runner.asks.len(), 1);
        assert_eq!(runner.asks[0].pc.as_deref(), Some(TV));
        assert_eq!(
            runner.asks[0].text,
            "Game started on TV-PC. Play Pad on TV-PC."
        );
        let before = now + Duration::from_secs(29);
        assert_eq!(runner.step(&all, &mut world, before, true), []);
        let after = now + Duration::from_secs(30);
        let done = runner.step(&all, &mut world, after, true);
        assert_eq!(done.len(), orders);
        assert!(runner.asks.is_empty());
    }
}

#[test]
fn a_device_moved_by_hand_while_it_asks_stays() {
    let night = json!([{"kind": "time_between", "value": "20:00-23:00"}]);
    let all = follow(&json!({"on_time_out": "do", "only_if": night}));
    let ask = || {
        let mut world = world();
        world.time = Some((22 * 60, 3));
        let (mut runner, now) = settled(&all, &mut world);
        game(true, &mut world);
        assert_eq!(runner.step(&all, &mut world, now, true), []);
        assert_eq!(runner.asks.len(), 1);
        (world, runner, now + Duration::from_secs(30))
    };
    let (mut world, mut runner, later) = ask();
    assert_eq!(runner.step(&all, &mut world, later, true).len(), 1);

    let (mut world, mut runner, later) = ask();
    world.by_hand.insert(PAD.into());
    assert_eq!(runner.step(&all, &mut world, later, true), []);
    assert_eq!(runner.runs[0]["outcome"], "nothing");

    let (mut world, mut runner, _) = ask();
    world.time = Some((23 * 60, 3));
    let yes = runner.asks.remove(0);
    assert!(runner.answered(yes, &world).is_some(), "they decided");
    let (_, mut runner, later) = ask();
    assert_eq!(runner.step(&all, &mut world, later, true), []);
    assert_eq!(runner.runs[0]["outcome"], "conditions");
}

#[test]
fn a_woken_pc_is_quiet_only_about_coming_on() {
    let body = json!({"name": "News", "ask": false,
                          "when": [{"kind": "pc_on"}, {"kind": "room_empty"}],
                          "do": [{"kind": "notify", "value": "News"}]});
    let mut config = Config::default();
    config.patch_automation("0000000a", &body).unwrap();
    let (world, now) = (world(), Instant::now());
    let mut runner = Runner::default();
    runner.quiet.push((TV.into(), now + QUIET_WAKE));
    for (kind, orders) in [("pc_on", 0), ("room_empty", 1)] {
        let event = Event {
            kind,
            pc: Some(TV.into()),
            ..Event::default()
        };
        let done = runner.happened(&config.automations, &event, &world, now);
        assert_eq!(done.len(), orders, "{kind}");
    }
}

#[test]
fn a_battery_is_also_known_where_the_device_doesnt_play() {
    let last = |ago: u64| json!({"percent": 15, "ago_s": ago});
    let at = |battery: Value, connected: bool, ago: u64| {
        battery_of(&json!({"battery": battery, "connected": connected,
                               "last_battery": last(ago)}))
    };
    assert_eq!(at(json!(60), true, 5), Some(60));
    assert_eq!(at(Value::Null, true, 300), Some(15));
    assert_eq!(at(Value::Null, true, 3600), None, "from before it slept");
    assert_eq!(at(Value::Null, false, 5), None);
    assert_eq!(battery_of(&json!({"connected": true})), None);
}

#[test]
fn whats_moved_by_hand_isnt_put_back_after_another_server_took_over() {
    let mut world = world();
    let before = PlayedBefore {
        computer: DESK.into(),
        by: "0000000a".into(),
        to: TV.into(),
    };
    world.before.insert(PAD.into(), before);
    let active = crate::automation::Active::default();
    let mut back = |set_to: &str, plays: bool, by_hand: bool| {
        world.devices.get_mut(PAD).unwrap().set_to = set_to.into();
        world.pcs.get_mut(TV).unwrap().plays = plays;
        world.by_hand = by_hand.then(|| PAD.to_owned()).into_iter().collect();
        active.put_back("0000000a", &world).len()
    };
    assert_eq!(back(TV, true, false), 1);
    assert_eq!(back("default", false, false), 1, "its PC plays none");
    assert_eq!(back("default", true, false), 0);
    assert_eq!(back(DESK, true, false), 0);
    assert_eq!(back(TV, true, true), 0);
}

#[test]
fn a_notification_for_a_pc_that_is_off_is_shown_nowhere() {
    let shared = Shared::new(Config::default(), None, Arc::default());
    let mut world = world();
    world.pcs.get_mut(TV).unwrap().on = false;
    let order = |pc: &str| Order {
        automation: "0000000a".into(),
        name: "Say".into(),
        why: "Test".into(),
        todo: vec![Do::Notify {
            pc: Some(pc.into()),
            text: "Bed".into(),
        }],
        why_not: Vec::new(),
        event: Event::default(),
        undoing: false,
    };
    shared.run_order(&order(TV), &world);
    let said = shared.automations_status();
    assert_eq!(said["tells"], json!([]));
    assert_eq!(said["runs"][0]["outcome"], "failed");
    let text = said["runs"][0]["text"].as_str().unwrap().to_owned();
    assert!(text.contains("TV-PC is off"), "{text}");
    shared.run_order(&order(DESK), &world);
    assert_eq!(shared.automations_status()["tells"][0]["pc"], DESK);
}

#[test]
fn it_runs_once_on_one_server_and_a_question_ends_with_the_game() {
    let all = follow(&json!({"ask": false}));
    let mut world = world();
    let (mut runner, now) = settled(&all, &mut world);
    game(true, &mut world);
    assert_eq!(runner.step(&all, &mut world, now, true).len(), 1);
    for on in [false, true] {
        game(on, &mut world);
        assert_eq!(runner.step(&all, &mut world, now, true), [], "it rests");
    }
    let (mut other, now) = settled(&all, &mut world);
    game(false, &mut world);
    other.step(&all, &mut world, now, false);
    game(true, &mut world);
    assert_eq!(other.step(&all, &mut world, now, false), []);

    let all = follow(&json!({}));
    game(false, &mut world);
    let (mut runner, now) = settled(&all, &mut world);
    game(true, &mut world);
    runner.step(&all, &mut world, now, true);
    game(false, &mut world);
    assert_eq!(runner.step(&all, &mut world, now, true), []);
    assert!(runner.asks.is_empty());
    assert_eq!(runner.runs[0]["outcome"], "over");
}

#[test]
fn what_was_moved_goes_back_when_the_game_ends() {
    let all = follow(&json!({"ask": false}));
    let mut world = world();
    let (mut runner, now) = settled(&all, &mut world);
    game(true, &mut world);
    let orders = runner.step(&all, &mut world, now, true);
    let before = PlayedBefore {
        computer: "default".into(),
        by: "0000000a".into(),
        to: TV.into(),
    };
    world.before.insert(PAD.into(), before);
    world.devices.get_mut(PAD).unwrap().set_to = TV.into();
    let active = orders[0].event.active("Follow the game").unwrap();
    world.active.insert("0000000a".into(), active);
    assert_eq!(runner.step(&all, &mut world, now, true), []);
    game(false, &mut world);
    assert_eq!(runner.step(&all, &mut world, now, true), []);
    let orders = runner.step(&all, &mut world, now + OVER_AFTER, true);
    let devices = vec![PAD.to_owned()];
    assert_eq!(orders[0].todo, [Do::SendBack { devices }]);
    assert!(orders[0].undoing);

    // The game goes on: put back when it's turned off or removed, but
    // not in the first moments after a start.
    game(true, &mut world);
    let off = follow(&json!({"on": false}));
    for (all, why) in [(off, "turned off"), (BTreeMap::new(), "removed")] {
        let mut runner = Runner::default();
        assert_eq!(runner.step(&all, &mut world, now, true), []);
        let orders = runner.step(&all, &mut world, now + SETTLE, true);
        assert!(orders[0].why.contains(why) && orders[0].todo.len() == 1);
    }
}

#[test]
fn what_automations_and_pcs_move_isnt_moved_by_hand() {
    let mut world = world();
    let mut runner = Runner::default();
    runner.see_hands(&world);
    // Another server's automation moves it, and it goes back.
    let before = PlayedBefore {
        computer: "default".into(),
        by: "0000000a".into(),
        to: TV.into(),
    };
    world.before.insert(PAD.into(), before);
    world.devices.get_mut(PAD).unwrap().set_to = TV.into();
    assert!(runner.see_hands(&world).is_empty());
    world.before.clear();
    world.devices.get_mut(PAD).unwrap().set_to = "default".into();
    assert!(runner.see_hands(&world).is_empty());
    // Its PC plays no devices, and does again.
    world.devices.get_mut(PAD).unwrap().set_to = TV.into();
    assert_eq!(runner.see_hands(&world), [PAD]);
    world.away.insert(TV.into(), BTreeSet::from([PAD.into()]));
    world.devices.get_mut(PAD).unwrap().set_to = "default".into();
    assert!(runner.see_hands(&world).is_empty());
    world.away.clear();
    world.devices.get_mut(PAD).unwrap().set_to = TV.into();
    assert!(runner.see_hands(&world).is_empty());
}

#[test]
fn what_a_nodes_bluetooth_brings_about_sets_none_off() {
    let body = json!({"name": "Empty", "ask": false, "when": [{"kind": "room_empty"}],
                          "do": [{"kind": "notify", "value": "Empty"}]});
    let mut config = Config::default();
    config.patch_automation("0000000a", &body).unwrap();
    let (world, now) = (world(), Instant::now());
    let event = Event {
        kind: "room_empty",
        room: Some("0000000d".into()),
        ..Event::default()
    };
    let mut runner = Runner::default();
    runner.quiet.push(("room:0000000d".into(), now + QUIET));
    let mut happened = || {
        runner
            .happened(&config.automations, &event, &world, now)
            .len()
    };
    assert_eq!(happened(), 0);
    runner.quiet.clear();
    assert_eq!(
        runner
            .happened(&config.automations, &event, &world, now)
            .len(),
        1
    );
}

#[test]
fn numbers_and_profiles_are_kept_in_the_settings_and_put_back() {
    const OTHER: &str = "28:CD:C1:00:00:A2";
    let shared = Shared::new(Config::default(), None, Arc::default());
    let body = json!({"name": "Swap", "buttons": {"A": "B"}});
    let swap = shared.add_button_profile(&body).unwrap()["id"].clone();
    let swap = swap.as_str().unwrap();
    shared.edit_settings_anyway(|c| {
        c.automations = follow(&json!({}));
        c.patch_device(PAD, &json!({"player": "2"})).unwrap();
        c.patch_device(OTHER, &json!({"player": "1"})).unwrap();
    });
    let start = shared.config().clone();
    let mut world = world();
    let devices = vec![PAD.to_owned()];
    let mut order = Order {
        automation: "0000000a".into(),
        name: "Follow".into(),
        why: "Test".into(),
        todo: vec![
            Do::Player {
                device: PAD.into(),
                number: "1".into(),
            },
            Do::Buttons {
                devices,
                profile: swap.into(),
            },
        ],
        event: Event {
            kind: "program_starts",
            pc: Some(TV.into()),
            program: Some("game.exe".into()),
            ..Event::default()
        },
        why_not: Vec::new(),
        undoing: false,
    };
    shared.run_order(&order, &world);
    let config = shared.config().clone();
    assert_eq!(config.device(PAD).player_at(DESK), "1");
    assert_eq!(config.device(OTHER).player_at(DESK), "auto");
    let text = toml::to_string_pretty(&config).unwrap();
    assert_eq!(Config::from_toml(&text).unwrap(), config);

    let active = &config.automations_active["0000000a"];
    world.devices.get_mut(PAD).unwrap().buttons_now = swap.into();
    let mut other = world.devices[PAD].clone();
    other.buttons_now.clear();
    world.devices.insert(OTHER.into(), other);
    order.todo = active.put_back("0000000a", &world);
    order.undoing = true;
    shared.run_order(&order, &world);
    assert_eq!(*shared.config(), start);
}

#[test]
fn what_cant_be_put_back_is_kept_and_tried_again() {
    let shared = Shared::new(Config::default(), None, Arc::default());
    let id = "0000000a".to_owned();
    let active = crate::automation::Active {
        // No such server, so it's refused.
        back: vec![Back::plays(TV, false)],
        ..crate::automation::Active::default()
    };
    shared.edit_settings_anyway(|c| {
        c.automations_active.insert(id.clone(), active.clone());
    });
    let order = Order {
        automation: id.clone(),
        name: "Couch".into(),
        why: "It is over".into(),
        todo: vec![Do::Plays {
            pc: TV.into(),
            on: true,
        }],
        why_not: Vec::new(),
        event: Event::default(),
        undoing: true,
    };
    for _ in 1..UNDO_TRIES {
        shared.run_order(&order, &world());
        assert_eq!(shared.config().automations_active[&id], active);
    }
    shared.run_order(&order, &world());
    assert!(shared.config().automations_active.is_empty(), "given up");
}

#[test]
fn a_device_set_elsewhere_by_hand_is_left_alone() {
    let mut world = world();
    let mut runner = Runner::default();
    let now = Instant::now();
    runner.tracker.look(&world, now);
    assert!(runner.see_hands(&world).is_empty());
    world.devices.get_mut(PAD).unwrap().set_to = TV.into();
    assert_eq!(runner.see_hands(&world), [PAD]);
    assert!(runner.see_hands(&world).is_empty());
    assert!(runner.by_hand.contains(PAD), "until it sleeps");
    world.devices.get_mut(PAD).unwrap().connected = false;
    runner.tracker.look(&world, now);
    runner.tracker.look(&world, now + Duration::from_secs(11));
    runner.see_hands(&world);
    assert!(runner.by_hand.is_empty());
}

#[test]
fn moving_and_sending_back_change_the_settings() {
    let shared = Shared::new(Config::default(), None, Arc::default());
    let own = shared.computers().own_id();
    shared.edit_settings_anyway(|c| {
        c.patch_device(PAD, &json!({"computer": TV})).unwrap();
    });
    let mut world = world();
    world.pcs.insert(own.clone(), Pc::default());
    let order = |todo| Order {
        automation: "0000000a".into(),
        name: "Couch".into(),
        why: "Test".into(),
        todo: vec![todo],
        why_not: Vec::new(),
        event: Event::default(),
        undoing: false,
    };
    let devices = vec![PAD.to_owned()];
    let play = Do::Play {
        devices: devices.clone(),
        pc: own.clone(),
    };
    shared.run_order(&order(play), &world);
    assert_eq!(shared.config().device(PAD).computer, "this");
    assert_eq!(shared.config().played_before[PAD].computer, TV);
    // Another one's, later: from where it plays now.
    let mut later = order(Do::Play {
        devices: devices.clone(),
        pc: DESK.into(),
    });
    later.automation = "0000000b".into();
    shared.run_order(&later, &world);
    assert_eq!(shared.config().played_before[PAD].computer, own);
    shared.edit_settings_anyway(|c| {
        c.played_before.get_mut(PAD).unwrap().computer = TV.into();
    });
    shared.run_order(&order(Do::SendBack { devices }), &world);
    assert_eq!(shared.config().device(PAD).computer, TV);
    assert!(shared.config().played_before.is_empty());
    let runs = shared.automations_status()["runs"].clone();
    assert_eq!(runs[0]["outcome"], "done");
    let gone = shared.answer_automation("0000000b", true, false);
    assert_eq!(gone.unwrap_err().status, 404);
}

#[test]
fn two_people_signed_in_dont_take_each_others_game_away() {
    let shared = Shared::new(Config::default(), None, Arc::default());
    let game = json!({"tray": 1, "running": ["game.exe"], "full_screen": ["game.exe"],
                      "looked_for": ["game.exe"], "looked_full": true});
    shared.programs_reported(&game);
    shared.programs_reported(
        &json!({"tray": 2, "running": ["game.exe"], "full_screen": [],
                                     "looked_for": ["game.exe"], "looked_full": true}),
    );
    let said = shared.automations_status();
    assert_eq!(said["programs"]["full_screen"], json!(["game.exe"]));
    assert_eq!(said["programs"]["looked_full"], true);
    let mut left = game;
    left["full_screen"] = json!([]);
    shared.programs_reported(&left);
    let said = shared.automations_status();
    assert_eq!(said["programs"]["full_screen"], json!([]));
}

#[test]
fn the_tray_looks_only_for_what_automations_need() {
    let shared = Shared::new(Config::default(), None, Arc::default());
    assert_eq!(
        shared.programs_wanted(),
        json!({"programs": [], "full_screen": false, "list": false})
    );
    shared.edit_settings_anyway(|c| c.automations = follow(&json!({})));
    assert_eq!(shared.list_programs()["tray"], false);
    shared.programs_reported(&json!({"running": ["Game.exe"], "windows": [{"name": "a.exe"}]}));
    assert_eq!(shared.list_programs()["programs"][0]["name"], "a.exe");
    let wanted = shared.programs_wanted();
    assert_eq!(wanted["programs"], json!(["game.exe"]));
    assert_eq!(wanted["list"], true);
    let said = shared.automations_status();
    assert_eq!(said["programs"]["running"], json!(["game.exe"]));
    assert!(said["programs"].get("windows").is_none());
    let tried = json!({"name": "T", "when": [{"kind": "device_connects"}],
                           "do": [{"kind": "notify", "value": "Hello"}]});
    let tried = shared.try_automation(&tried).unwrap();
    assert_eq!(tried["do"], json!([]), "no device was ever seen");
    let tried = json!({"name": "T", "when": [{"kind": "time", "value": "20:00"}],
                           "only_if": [{"kind": "weekday", "value": "1,2,3,4,5,6,7"}],
                           "do": [{"kind": "notify", "value": "Hello"}]});
    let tried = shared.try_automation(&tried).unwrap();
    assert_eq!(tried["conditions"][0]["holds"], true, "the time is known");
}
