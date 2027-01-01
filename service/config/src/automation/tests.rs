use super::*;
use crate::hid_kind::Kind;

const PAD: &str = "28:CD:C1:00:00:A1";
const KEYS: &str = "28:CD:C1:00:00:A2";
const DESK: &str = "RC00000000000001";
const TV: &str = "RC00000000000002";

fn device(name: &str, kind: Kind, room: &str, plays: &str) -> Device {
    Device {
        name: name.into(),
        connected: true,
        room: Some(room.into()),
        node: None,
        plays: Some(plays.into()),
        set_to: "default".into(),
        battery: None,
        mate: None,
        traits: Traits::new(name, kind, 0),
        player: "auto".into(),
        buttons_now: String::new(),
    }
}

fn world() -> World {
    let pc = |name: &str, room: &str| Pc {
        name: name.into(),
        on: true,
        plays: true,
        room: Some(room.into()),
        programs: Some(Programs::default()),
    };
    let room = |name: &str, pc: &str| Room {
        name: name.into(),
        pc: Some(pc.into()),
        inside: None,
    };
    World {
        devices: BTreeMap::from([
            (PAD.into(), device("Pad", Kind::Controller, "office", DESK)),
            (KEYS.into(), device("Keys", Kind::Keyboard, "office", DESK)),
        ]),
        pcs: BTreeMap::from([
            (DESK.into(), pc("DESK-PC", "office")),
            (TV.into(), pc("TV-PC", "living")),
        ]),
        rooms: BTreeMap::from([
            ("office".into(), room("Office", DESK)),
            ("living".into(), room("Living room", TV)),
        ]),
        time: Some((20 * 60, 3)),
        ..World::default()
    }
}

fn part(kind: &str) -> Part {
    Part {
        kind: kind.into(),
        ..Part::default()
    }
}

fn follow_the_game() -> Automation {
    Automation {
        name: "Follow the game".into(),
        undo: true,
        when: vec![Part {
            program: "Game.exe".into(),
            ..part("program_starts")
        }],
        actions: vec![Part {
            devices: vec!["type:controller".into()],
            pc: HERE.into(),
            ..part("play_on")
        }],
        ..Automation::default()
    }
    .checked()
    .unwrap()
}

#[test]
fn a_game_takes_the_controllers_along_and_is_over_when_it_ends() {
    let (mut world, mut tracker) = (world(), Tracker::default());
    let now = Instant::now();
    assert_eq!(tracker.look(&world, now), []);
    let running = |world: &mut World, on: bool| {
        let programs = world.pcs.get_mut(TV).unwrap().programs.as_mut().unwrap();
        programs.running = on.then(|| "game.exe".to_owned()).into_iter().collect();
    };
    let automation = follow_the_game();
    running(&mut world, true);
    let events = tracker.look(&world, now);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].text(&world), "Game started on TV-PC");
    assert!(automation.fires("a", &events[0], &world));
    let active = events[0].active("Follow").unwrap();
    assert!(tracker.lasts(&active, now));
    let (plan, why_not) = automation.plan(&events[0], &world);
    assert_eq!(why_not, [""; 0]);
    let wanted = Do::Play {
        devices: vec![PAD.into()],
        pc: TV.into(),
    };
    assert_eq!(plan, [wanted]);
    assert_eq!(plan[0].text(&world), "Play Pad on TV-PC");

    // Moved by hand, it stays; there already, there's nothing to do.
    world.by_hand.insert(PAD.into());
    assert_eq!(automation.plan(&events[0], &world).0, []);
    world.by_hand.clear();
    world.devices.get_mut(PAD).unwrap().plays = Some(TV.into());
    let (plan, why_not) = automation.plan(&events[0], &world);
    assert!(plan.is_empty());
    assert_eq!(why_not, ["Its devices play on TV-PC already"]);

    running(&mut world, false);
    assert_eq!(tracker.look(&world, now)[0].kind, "program_ends");
    assert!(!tracker.lasts(&active, now));
}

#[test]
fn a_game_goes_on_while_its_pc_isnt_heard_of_for_a_moment() {
    let (mut world, mut tracker) = (world(), Tracker::default());
    let now = Instant::now();
    let at = |s| now + Duration::from_secs(s);
    tracker.look(&world, now);
    let game = Programs {
        running: BTreeSet::from(["game.exe".to_owned()]),
        ..Programs::default()
    };
    world.pcs.get_mut(TV).unwrap().programs = Some(game.clone());
    let active = tracker.look(&world, now)[0].active("Follow").unwrap();
    // The link is cut: the last status is still there, then it isn't.
    world.pcs.get_mut(TV).unwrap().on = false;
    assert_eq!(tracker.look(&world, at(2)), []);
    world.pcs.get_mut(TV).unwrap().programs = None;
    assert_eq!(tracker.look(&world, at(20)), []);
    assert!(tracker.lasts(&active, at(20)));
    let tv = world.pcs.get_mut(TV).unwrap();
    (tv.on, tv.programs) = (true, Some(game));
    assert_eq!(tracker.look(&world, at(25)), [], "it didn't start again");
    world.pcs.get_mut(TV).unwrap().on = false;
    world.pcs.get_mut(TV).unwrap().programs = None;
    tracker.look(&world, at(26));
    tracker.look(&world, at(57));
    assert!(!tracker.lasts(&active, at(57)), "it's really off");
}

#[test]
fn a_program_that_ran_before_it_was_looked_for_didnt_start() {
    let (mut world, mut tracker) = (world(), Tracker::default());
    let now = Instant::now();
    let mut said = |running: &[&str], looked_for: &[&str], full: bool| {
        let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        world.pcs.get_mut(TV).unwrap().programs = Some(Programs {
            running: set(running),
            full_screen: BTreeSet::from(["video.exe".to_owned()]),
            looked_for: Some(set(looked_for)),
            looked_full: Some(full),
        });
        let events = tracker.look(&world, now);
        events.iter().map(|e| e.kind).collect::<Vec<_>>()
    };
    assert_eq!(said(&[], &["other.exe"], false), [""; 0]);
    let both = ["other.exe", "game.exe"];
    assert_eq!(said(&["game.exe"], &both, true), [""; 0]);
    assert_eq!(said(&[], &both, true), ["program_ends"]);
    assert_eq!(said(&["game.exe"], &both, true), ["program_starts"]);
    let again = ["other.exe", "game.exe", "game"];
    assert_eq!(said(&["game.exe", "game"], &again, true), [""; 0]);
    assert_eq!(said(&[], &["other.exe"], true), [""; 0], "not looked for");
}

#[test]
fn a_pc_that_plays_again_can_have_devices_played_on_it_next() {
    let mut world = world();
    world.pcs.get_mut(TV).unwrap().plays = false;
    let mut automation = follow_the_game();
    automation.actions[0].pc = TV.into();
    let event = Event {
        kind: "program_starts",
        pc: Some(DESK.into()),
        ..Event::default()
    };
    assert_eq!(automation.plan(&event, &world).0, []);
    let on = Part {
        pc: TV.into(),
        value: "on".into(),
        ..part("plays")
    };
    automation.actions.insert(0, on);
    let (plan, why_not) = automation.plan(&event, &world);
    assert_eq!(plan.len(), 2);
    assert_eq!(why_not, [""; 0]);
}

#[test]
fn a_kind_of_device_goes_to_sleep() {
    let mut world = world();
    world.devices.get_mut(PAD).unwrap().connected = false;
    let slept = Event {
        kind: "device_sleeps",
        device: Some(PAD.into()),
        ..Event::default()
    };
    let when = |kind: &str| Part {
        devices: vec![kind.into()],
        ..part("device_sleeps")
    };
    assert!(when("type:controller").is(&slept, "a", &world));
    assert!(!when("type:keyboard").is(&slept, "a", &world));
    assert!(world.chosen(&["type:controller".into()], &slept).is_empty());
}

#[test]
fn what_one_made_so_isnt_what_another_goes_back_to() {
    let back = |was: &str, set: &str| Back {
        what: "buttons".into(),
        about: PAD.into(),
        was: was.into(),
        set: set.into(),
        ..Back::default()
    };
    let (mut one, mut two) = (Active::default(), Active::default());
    one.add(vec![back("", "0000000a")]);
    two.add(vec![back("0000000a", "0000000b")]);
    let mut world = world();
    world.devices.get_mut(PAD).unwrap().buttons_now = "0000000b".into();
    assert_eq!(one.put_back("1", &world), [], "it's the other's now");
    two.without(&one);
    let usual = Do::Buttons {
        devices: vec![PAD.into()],
        profile: String::new(),
    };
    assert_eq!(two.put_back("2", &world), [usual]);
}

#[test]
fn walking_to_another_room_and_a_short_gap_are_told_apart() {
    let (mut world, mut tracker) = (world(), Tracker::default());
    let now = Instant::now();
    let kinds = |events: Vec<Event>| events.iter().map(|e| e.kind).collect::<Vec<_>>();
    world.devices.remove(KEYS);
    tracker.look(&world, now);
    let pad = |world: &mut World, connected: bool, room: &str| {
        let pad = world.devices.get_mut(PAD).unwrap();
        pad.connected = connected;
        pad.room = Some(room.into());
    };
    pad(&mut world, false, "office");
    assert_eq!(tracker.look(&world, now), []);
    pad(&mut world, true, "living");
    let events = tracker.look(&world, now + Duration::from_secs(3));
    assert_eq!(events[0].room.as_deref(), Some("living"));
    assert_eq!(
        kinds(events),
        ["device_changes_room", "room_first", "room_empty"]
    );
    pad(&mut world, false, "office");
    tracker.look(&world, now + Duration::from_secs(4));
    let events = tracker.look(&world, now + Duration::from_secs(20));
    assert_eq!(events[0].room.as_deref(), Some("living"));
    assert_eq!(kinds(events), ["device_sleeps", "room_empty"]);
    assert!(!tracker.present(PAD));
    pad(&mut world, true, "office");
    let events = tracker.look(&world, now + Duration::from_secs(21));
    assert_eq!(kinds(events), ["device_connects", "room_first"]);
}

#[test]
fn a_room_counts_the_devices_in_its_rooms() {
    let (mut world, mut tracker) = (world(), Tracker::default());
    let now = Instant::now();
    world.devices.remove(KEYS);
    let flat = Room {
        name: "Flat".into(),
        ..Room::default()
    };
    world.rooms.insert("flat".into(), flat);
    for room in ["office", "living"] {
        world.rooms.get_mut(room).unwrap().inside = Some("flat".into());
    }
    let fires = |events: &[Event], world: &World, kind: &str, room: &str| {
        let when = Part {
            room: room.into(),
            ..part(kind)
        };
        events.iter().filter(|e| when.is(e, "1", world)).count()
    };
    world.devices.get_mut(PAD).unwrap().connected = false;
    tracker.look(&world, now);
    world.devices.get_mut(PAD).unwrap().connected = true;
    let events = tracker.look(&world, now);
    assert_eq!(fires(&events, &world, "device_connects", "flat"), 1);
    assert_eq!(fires(&events, &world, "room_first", "flat"), 1);
    assert_eq!(fires(&events, &world, "room_first", ""), 1, "not twice");
    // From one of its rooms to the other: not news to the flat.
    world.devices.get_mut(PAD).unwrap().room = Some("living".into());
    let events = tracker.look(&world, now);
    for (kind, room, times) in [
        ("device_changes_room", "living", 1),
        ("device_changes_room", "flat", 0),
        ("room_empty", "office", 1),
        ("room_empty", "flat", 0),
    ] {
        assert_eq!(fires(&events, &world, kind, room), times, "{kind} {room}");
    }
    let here = Event::default();
    let has = |kind: &str| Part {
        room: "flat".into(),
        devices: vec!["room:flat".into()],
        ..part(kind)
    };
    assert!(has("room_has_devices").holds(&here, &world));
    assert!(has("device_in_room").holds(&here, &world));
    world.devices.get_mut(PAD).unwrap().connected = false;
    tracker.look(&world, now);
    let events = tracker.look(&world, now + ASLEEP_AFTER);
    assert_eq!(fires(&events, &world, "room_empty", "flat"), 1);
    assert_eq!(fires(&events, &world, "room_empty", ""), 1, "not twice");
    assert!(!has("room_has_devices").holds(&here, &world));
}

#[test]
fn a_pc_is_off_after_a_while_and_a_battery_is_low_once() {
    let (mut world, mut tracker) = (world(), Tracker::default());
    let now = Instant::now();
    world.devices.get_mut(PAD).unwrap().battery = Some(30);
    tracker.look(&world, now);
    world.pcs.get_mut(TV).unwrap().on = false;
    assert_eq!(tracker.look(&world, now), []);
    let later = now + Duration::from_secs(31);
    assert_eq!(tracker.look(&world, later)[0].kind, "pc_off");
    world.pcs.get_mut(TV).unwrap().on = true;
    assert_eq!(tracker.look(&world, later)[0].kind, "pc_on");

    let low = Automation {
        when: vec![Part {
            value: "20".into(),
            ..part("battery_low")
        }],
        ..follow_the_game()
    };
    let mut fired = |percent| {
        world.devices.get_mut(PAD).unwrap().battery = Some(percent);
        let events = tracker.look(&world, later);
        events.iter().filter(|e| low.fires("a", e, &world)).count()
    };
    let levels = [25, 20, 21, 20, 10, 90, 15];
    assert_eq!(levels.map(&mut fired), [0, 1, 0, 0, 0, 0, 1]);
}

#[test]
fn conditions_hold_either_way_round_but_not_when_unknown() {
    let world = world();
    let event = Event {
        kind: "device_connects",
        device: Some(PAD.into()),
        pc: Some(DESK.into()),
        room: Some("office".into()),
        ..Event::default()
    };
    let holds = |part: &Part| {
        let other = Part {
            not: true,
            ..part.clone()
        };
        (part.holds(&event, &world), other.holds(&event, &world))
    };
    let value = |kind: &str, value: &str| Part {
        value: value.into(),
        ..part(kind)
    };
    assert_eq!(holds(&value("time_between", "19:00-21:00")), (true, false));
    assert_eq!(holds(&value("time_between", "22:00-07:00")), (false, true));
    assert_eq!(holds(&value("weekday", "3,4")), (true, false));
    let room = |room: &str| Part {
        room: room.into(),
        ..part("room_has_devices")
    };
    assert_eq!(holds(&room(HERE)), (true, false));
    assert_eq!(holds(&room("living")), (false, true));
    assert_eq!(holds(&room("gone")), (false, false));
    let plays = |pc: &str| Part {
        devices: vec![IT.into()],
        pc: pc.into(),
        ..part("device_plays_on")
    };
    assert_eq!(holds(&plays("room:here")), (true, false));
    assert_eq!(holds(&plays(TV)), (false, true));
}

#[test]
fn a_set_time_comes_once_also_over_midnight() {
    let (mut world, mut tracker) = (world(), Tracker::default());
    let now = Instant::now();
    let mut at = |minute| {
        world.time = Some((minute, 1));
        let events = tracker.look(&world, now);
        events.iter().filter_map(|e| e.at).collect::<Vec<_>>()
    };
    assert_eq!(at(1438), [0; 0]);
    assert_eq!(at(1438), [0; 0]);
    assert_eq!(at(1), [1439, 0, 1]);
    assert_eq!(at(700).len(), 5, "asleep since: only the last few");
    assert_eq!(at(699), [0; 0], "set back");
    assert_eq!(at(700), [0; 0], "it has been");
    assert_eq!(at(701), [701]);
    assert_eq!(at(641), [0; 0], "summer time is over");
    assert_eq!(at(702), [702]);
}

#[test]
fn only_whole_automations_are_kept_and_trying_one_finds_an_example() {
    let good = follow_the_game();
    let with = |change: &dyn Fn(&mut Automation)| {
        let mut a = good.clone();
        change(&mut a);
        a.checked().map_err(|(field, _)| field)
    };
    assert_eq!(with(&|a| a.name = " ".into()), Err("name"));
    assert_eq!(with(&|a| a.when.clear()), Err("when"));
    assert_eq!(with(&|a| a.actions[0].devices.clear()), Err("devices"));
    assert_eq!(with(&|a| a.actions[0].kind = "run".into()), Err("do"));
    assert_eq!(
        with(&|a| a.when[0].program = "C:\\x".into()),
        Err("program")
    );
    let timed = with(&|a| {
        a.when = vec![Part {
            value: "21:30".into(),
            ..part("time")
        }];
    });
    assert!(!timed.unwrap().undo);

    let world = world();
    let event = good.example("a", &world).unwrap();
    assert!(good.fires("a", &event, &world));
    assert_eq!(event.pc.as_deref(), Some(DESK));
    assert!(same_program("eldenring_launcher.exe", "eldenring_launc"));
    assert!(same_program("Game", "game.exe") && !same_program("game", "gamer.exe"));

    // As the settings file keeps it.
    let kept = BTreeMap::from([("a".to_owned(), good.clone())]);
    let text = toml::to_string_pretty(&kept).unwrap();
    assert_eq!(
        toml::from_str::<BTreeMap<String, Automation>>(&text).unwrap(),
        kept
    );
    let mut without = good;
    without.when[0].pc = TV.into();
    assert!(without.forget_pc(TV) && !without.on);
    assert!(without.checked().is_ok());
}
