use super::*;

const MS: Duration = Duration::from_millis(1);

fn held(buttons: u32) -> PadState {
    PadState {
        buttons,
        ..pad_state(&State::default(), Faces::default())
    }
}

#[test]
fn the_window_is_told_who_plays_and_who_waits() {
    const NODE: &str = "28CDC10000A1";
    let consoles = Consoles::default();
    let tell = || {
        let device = |n: usize| {
            json!({"address": n.to_string(), "busid": "9-9", "connected": true,
                       "plays_on": null})
        };
        let mut state = json!({
            "nodes": [{"serial": NODE}, {"serial": "28CDC10000A2"}],
            "devices": (0..6).map(device).collect::<Vec<_>>(),
        });
        // The last one plays on this PC.
        consoles.decorate(&mut state, |address| {
            (address != "5").then(|| NODE.to_owned())
        });
        state
    };
    let state = tell();
    assert_eq!(state["nodes"][0]["console"], Value::Null, "not a console's");
    assert_eq!(state["devices"][0]["waiting"], true, "its node isn't there");

    let (outputs, _sent) = mpsc::channel();
    let connection = consoles.connect(NODE, outputs, None);
    connection.is_on(true);
    connection.asks_for(true);
    let mut players: Vec<Playing> = (0..5)
        .map(|n| consoles.play(NODE, &n.to_string(), None))
        .collect();
    for player in &mut players {
        player.hold(held(0), None);
        player.hold(held(0), None);
    }
    let state = tell();
    let console = json!({"connected": true, "on": true, "awake": true, "playing": 4, "waiting": 1, "most": 4});
    assert_eq!(state["nodes"][0]["console"], console);
    assert_eq!(state["nodes"][1]["console"], Value::Null);
    let devices = &state["devices"];
    assert_eq!(devices[0]["plays_on"], format!("node:{NODE}"));
    assert_eq!(devices[0]["waiting"], false);
    assert_eq!(devices[0]["console_full"], false);
    assert_eq!(devices[4]["console_full"], true);
    assert_eq!(devices[5]["plays_on"], Value::Null, "left as it was");

    // One goes, and the fifth has its place.
    players.remove(0);
    players[3].hold(held(0), None);
    let state = tell();
    assert_eq!(state["nodes"][0]["console"]["waiting"], 0);
    assert_eq!(state["nodes"][0]["console"]["playing"], 4);
    drop(connection);
    let console = &tell()["nodes"][0]["console"];
    assert_eq!(console["connected"], false);
    assert_eq!(console["on"], Value::Null);
}

#[test]
fn a_setting_names_a_node_only_with_a_plain_serial() {
    assert_eq!(node_of("node:28CDC10000A1"), Some("28CDC10000A1"));
    for other in ["this", "node:", "node:../x", "28CDC10000A1"] {
        assert_eq!(node_of(other), None, "{other}");
    }
}

#[test]
fn controls_become_a_pro_controllers() {
    let mut controls = State {
        buttons: button::A | button::X | button::DPAD_LEFT | button::GUIDE | button::SHARE,
        left_trigger: 127,
        right_trigger: 128,
        left_x: i16::MIN,
        left_y: i16::MAX,
        ..State::default()
    };
    let labels = Faces {
        by_label: true,
        ..Faces::default()
    };
    let pad = pad_state(&controls, labels);
    let others = pro_button::LEFT | pro_button::HOME | pro_button::CAPTURE | pro_button::ZR;
    assert_eq!(pad.buttons, pro_button::A | pro_button::X | others);
    assert_eq!((pad.left_x, pad.left_y), (0x200, 0xE00));
    assert_eq!((pad.right_x, pad.right_y), (0x800, 0x800));
    controls.left_trigger = 0;
    let pad = pad_state(&controls, Faces::default());
    assert_eq!(pad.buttons, pro_button::B | pro_button::Y | others);
    assert_eq!(pad.triggers, None, "a Pro Controller's are buttons");
    let xbox = Faces {
        kind: Kind::Xbox360,
        ..labels
    };
    let pad = pad_state(&controls, xbox);
    assert_eq!(pad.triggers, Some([0, 128]));
    assert_eq!(pad.buttons, pro_button::B | pro_button::Y | others);
}

#[test]
fn a_node_of_fewer_controllers_has_fewer_players() {
    const NODE: &str = "28CDC10000A1";
    let consoles = Consoles::default();
    let (outputs, _sent) = mpsc::channel();
    let connection = consoles.connect(NODE, outputs, None);
    let mut players: Vec<Playing> = (0..3)
        .map(|n| consoles.play(NODE, &n.to_string(), None))
        .collect();
    let hold = |players: &mut Vec<Playing>| {
        for player in players {
            player.hold(held(0), None);
        }
    };
    let told = || {
        let json = consoles.console(NODE).lock().json();
        (json["playing"].clone(), json["waiting"].clone())
    };
    hold(&mut players);
    assert_eq!(told(), (json!(3), json!(0)));
    consoles.set_most(NODE, 1);
    assert_eq!(told(), (json!(0), json!(0)), "dealt anew");
    hold(&mut players);
    hold(&mut players);
    assert_eq!(told(), (json!(1), json!(2)));
    players.remove(0); // the one that plays
    hold(&mut players);
    assert_eq!(told(), (json!(1), json!(1)));
    consoles.set_most(NODE, 4);
    // One that goes before it has held anything again.
    players.remove(0);
    hold(&mut players);
    assert_eq!(told(), (json!(1), json!(0)));
    drop(connection);
}

#[test]
fn motors_become_rumble() {
    let wants = as_rumble(ConsoleWants {
        rumble: NEUTRAL_RUMBLE,
        motors: [255, 0],
        ..ConsoleWants::default()
    });
    let (strong, weak) = motors(wants.rumble);
    assert!(strong > 250 && weak == 0, "{strong} {weak}");
    let still = ConsoleWants {
        rumble: NEUTRAL_RUMBLE,
        ..ConsoleWants::default()
    };
    assert_eq!(as_rumble(still), still);
}

#[test]
fn a_press_goes_until_confirmed_and_the_state_goes_on() {
    let t = Instant::now();
    let mut sender = Sender::default();
    assert_eq!(sender.due(), None, "nobody plays");
    sender.set(0, Some(held(0)), None, t);
    sender.next(t);
    sender.set(0, Some(held(8)), Some(1_000), t + MS);
    sender.set(0, Some(held(0)), Some(3_000), t + 2 * MS);
    assert_eq!(sender.due(), Some(t + GAP), "together");
    let packet = sender.next(t + GAP);
    let changes: Vec<_> = packet
        .changes
        .iter()
        .map(|c| (c.behind, c.buttons))
        .collect();
    assert_eq!((packet.number, changes), (3, vec![(1, 8), (0, 0)]));
    assert_eq!(sender.due(), Some(t + GAP + REPEAT_FIRST));
    assert_eq!(sender.next(t + 20 * MS).changes.len(), 2);
    assert_eq!(sender.due(), Some(t + 20 * MS + 2 * REPEAT_FIRST));

    sender.acked(2, t + 21 * MS);
    assert_eq!(sender.next(t + 50 * MS).changes.len(), 1);
    sender.acked(3, t + 51 * MS);
    assert_eq!(sender.shown(2, 9_000), Some(8_000));
    assert_eq!(sender.shown(2, 9_500), None, "once");
    assert_eq!(sender.due(), Some(t + 50 * MS + REPEAT_REST));
    assert!(sender.next(t + 150 * MS).changes.is_empty());
    assert!(!sender.overdue(t + 900 * MS), "nothing is owed");

    sender.set(0, None, None, t + 200 * MS);
    assert_eq!(sender.next(t + 200 * MS).slots, [None; CONSOLE_SLOTS]);
    assert!(sender.overdue(t + 350 * MS));
    sender.acked(4, t + 351 * MS);
    assert_eq!(sender.due(), None, "all let go of, and confirmed");
}

#[test]
fn old_changes_arent_pressed_and_a_packet_has_sixteen() {
    let t = Instant::now();
    let mut sender = Sender::default();
    for n in 0..20 {
        sender.set(1, Some(held(1 << (n % 2))), None, t);
    }
    assert_eq!(sender.next(t).changes.len(), MOST_CHANGES);
    let late = sender.next(t + TOO_OLD);
    assert!(late.changes.is_empty());
    assert_eq!(late.slots[1], Some(held(2)), "still held");
}

#[test]
fn players_take_free_slots_and_what_they_hold_goes_to_a_node_that_returns() {
    let consoles = Consoles::default();
    let mut first = consoles.play("A1", "1-1", None);
    let mut second = consoles.play("A1", "1-2", None);
    first.hold(held(1), None);
    second.hold(held(2), None);
    let (tx, rx) = mpsc::channel();
    let connection = consoles.connect("A1", tx, None);
    let next = || match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
        Message::ConsoleInput(input) => input.slots,
        other => panic!("{other:?}"),
    };
    assert_eq!(next(), [Some(held(1)), Some(held(2)), None, None]);
    drop(first);
    while next() != [None, Some(held(2)), None, None] {}
    let mut third = consoles.play("A1", "1-3", None);
    third.hold(held(4), None);
    while next() != [Some(held(4)), Some(held(2)), None, None] {}
    drop(connection);
    while rx.recv_timeout(Duration::from_secs(5)).is_ok() {}
}

/// The slots that are held, from the numbers alone.
fn slots(consoles: &Consoles) -> Vec<Option<u32>> {
    let console = consoles.console("A1");
    let state = console.lock();
    let held = state.sender.slots.iter();
    held.map(|slot| slot.map(|pad| pad.buttons)).collect()
}

#[test]
fn a_chosen_player_takes_its_own_slot_while_that_is_free() {
    let consoles = Consoles::default();
    let play = |key: &str, number| consoles.play("A1", key, None).as_player(number);
    let mut third = play("1-1", Some(3));
    let mut also = play("1-2", Some(3));
    let mut beyond = play("1-3", Some(8));
    third.hold(held(3), None);
    also.hold(held(1), None);
    beyond.hold(held(2), None);
    assert_eq!(slots(&consoles), [Some(1), Some(2), Some(3), None]);
}

#[test]
fn a_pairs_halves_are_one_player_and_an_absent_one_keeps_its_slot() {
    let consoles = Consoles::default();
    let mut left = consoles.play("A1", "1-1", None);
    let mut right = consoles.play("A1", "1-1", None);
    left.hold(held(1), None);
    right.hold(held(3), None);
    assert_eq!(slots(&consoles), [Some(3), None, None, None]);
    drop(left);
    assert_eq!(
        slots(&consoles),
        [Some(3), None, None, None],
        "the right one"
    );

    // Out of range: whoever comes meanwhile gets another slot.
    right.keep_slot(Duration::from_secs(60));
    drop(right);
    assert_eq!(slots(&consoles), [None; 4]);
    let mut other = consoles.play("A1", "1-2", None);
    other.hold(held(4), None);
    let mut back = consoles.play("A1", "1-1", None);
    back.hold(held(8), None);
    assert_eq!(slots(&consoles), [Some(8), Some(4), None, None]);
    // Away for too long, and moved elsewhere: free.
    back.keep_slot(Duration::ZERO);
    drop(back);
    let mut more: Vec<_> = (3..7)
        .map(|n| consoles.play("A1", &format!("1-{n}"), None))
        .collect();
    for (n, player) in (0..).zip(&mut more) {
        player.hold(held(16 << n), None);
    }
    assert_eq!(
        slots(&consoles),
        [Some(16), Some(4), Some(32), Some(64)],
        "a fifth waits"
    );
    drop(other);
    more[3].hold(held(1), None);
    assert_eq!(slots(&consoles)[1], Some(1), "until one is free");
}

#[test]
fn rumble_and_lights_reach_the_player_and_rumble_ends_with_silence() {
    let (told, telling) = mpsc::channel();
    let feel: Feel = Arc::new(move |output| {
        let _ = told.send(output);
    });
    let consoles = Consoles::default();
    let (tx, _rx) = mpsc::channel();
    let connection = consoles.connect("A1", tx, None);
    // The console set the lights before anybody played.
    let mut wants = [ConsoleWants::default(); CONSOLE_SLOTS];
    wants[0].lights = 0x03;
    connection.wants(wants);
    let mut player = consoles.play("A1", "1-1", Some(feel));
    player.hold(held(0), None);
    assert_eq!(telling.try_recv(), Ok(ConsoleOutput::Lights(3, None)));
    // Another colour from the window: the light follows, once.
    let mut colours = [[1, 2, 3]; CONSOLE_SLOTS];
    colours[0] = [9, 8, 7];
    consoles.set_colours("A1", colours);
    consoles.set_colours("A1", colours);
    let mine = ConsoleOutput::Lights(3, Some([9, 8, 7]));
    assert_eq!(telling.try_iter().collect::<Vec<_>>(), [mine]);
    assert_eq!(mine.light_colour(), Some([9, 8, 7]));
    connection.wants(wants);
    assert!(telling.try_recv().is_err(), "nothing new");

    wants[0].rumble = [0, 1, 0x40, 0x72, 0, 1, 0x40, 0x40];
    let began = Instant::now();
    connection.wants(wants);
    assert_eq!(
        telling.try_recv(),
        Ok(ConsoleOutput::Rumble(wants[0].rumble))
    );
    let still = Ok(ConsoleOutput::Rumble(NEUTRAL_RUMBLE));
    assert_eq!(telling.recv_timeout(Duration::from_secs(5)), still);
    assert!(began.elapsed() >= RUMBLE_SILENCE);

    // The node's connection ends, and the player leaves: both stop it.
    connection.wants(wants);
    drop(connection);
    assert_eq!(telling.try_iter().last(), still.ok());
    let connection = consoles.connect("A1", mpsc::channel().0, None);
    connection.wants(wants);
    drop(player);
    assert_eq!(
        telling.try_iter().last(),
        Some(ConsoleOutput::Rumble(NEUTRAL_RUMBLE))
    );
}

#[test]
fn a_console_is_away_once_its_node_was_gone_for_the_grace_period() {
    let consoles = Consoles::default();
    let grace = Duration::from_secs(10);
    let t = Instant::now();
    assert!(!consoles.is_away("A1", grace, t), "it may be on its way");
    assert!(!consoles.away_changed(grace, t + grace));
    assert!(consoles.away_changed(grace, t + 2 * grace));
    assert!(!consoles.away_changed(grace, t + 2 * grace), "said once");
    let connection = consoles.connect("A1", mpsc::channel().0, None);
    assert!(!consoles.is_away("A1", grace, t + 3 * grace));
    assert!(consoles.away_changed(grace, t + 3 * grace));
    assert_eq!(consoles.connected(), ["A1"]);
    drop(connection);
    assert!(!consoles.is_away("A1", grace, Instant::now()));
}

#[test]
fn a_mouse_goes_on_from_where_it_was() {
    const NODE: &str = "28CDC10000A1";
    let consoles = Consoles::default();
    let mut playing = consoles.play(NODE, "one", None);
    let by = |x, y, wheel| MouseMove {
        x,
        y,
        wheel,
        buttons: 0,
    };
    let total = || consoles.console(NODE).lock().sender.slots[0].unwrap().mouse;
    playing.hold_and_move(held(0), by(5, 5, 1), None);
    assert_eq!(total(), None, "an older node");
    assert!(!consoles.has_mouse(NODE));

    consoles.set_mouse(NODE, true);
    playing.hold_and_move(held(0), by(300, -2, -1), None);
    consoles.set_mouse(NODE, true);
    playing.hold_and_move(held(0), by(-1, 1, 0), None);
    let expected = MouseTotal {
        x: 299,
        y: u16::MAX,
        wheel: u8::MAX,
    };
    assert_eq!(total(), Some(expected));
    playing.hold(held(1), None);
    assert_eq!(total(), Some(expected));
    assert_eq!(mouse_buttons(3), 0x30);
}

#[test]
fn what_a_console_asks_as_an_xbox_360_host_would() {
    let loud = ConsoleOutput::Rumble([0, 1, 0x40, 0x72, 0, 0xC9, 0x40, 0x40]);
    let message = loud.for_xbox360().unwrap();
    let both = Some(xbox360::Output::Rumble {
        strong: 255,
        weak: 255,
    });
    assert_eq!(xbox360::parse_output(&message), both);
    for (lights, player) in [(0x01, 1), (0x70, 3), (0x0F, 4)] {
        let ring = ConsoleOutput::Lights(lights, None).for_xbox360().unwrap();
        assert_eq!(xbox360::ring_player(ring[2]), Some(player));
    }
    for lights in [0, 0x09] {
        assert_eq!(ConsoleOutput::Lights(lights, None).for_xbox360(), None);
    }
}
