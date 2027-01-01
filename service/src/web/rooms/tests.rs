use super::*;

const PAD: Address = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];

fn rules() -> Rules {
    Rules {
        by_signal: true,
        window: Duration::from_millis(150),
        weak_wait: Duration::from_millis(1500),
        weak_level: -75,
        margin_db: 6,
        prefer_last: true,
        crowded: Some(50),
        wired: Wired::default(),
        kinds: BTreeMap::new(),
    }
}

fn heard(node: &str, corrected: i16, usb: bool) -> Heard {
    Heard {
        node: node.into(),
        average: corrected,
        corrected,
        usb,
        busy: 0,
        skip: None,
    }
}

fn views(list: &[(&str, NodeView)]) -> BTreeMap<String, NodeView> {
    list.iter()
        .map(|(n, v)| ((*n).to_owned(), v.clone()))
        .collect()
}

fn view(offset_db: i8) -> NodeView {
    NodeView {
        name: String::new(),
        offset_db,
        usb: true,
        ..NodeView::default()
    }
}

#[test]
fn a_crowded_node_loses_to_one_that_hears_well_enough() {
    let busy = |node, dbm, busy| Heard {
        busy,
        ..heard(node, dbm, true)
    };
    let pick = |all: &[Heard], rules: &Rules| choose_uncrowded(all, Some("A"), rules, None);
    let all = [busy("A", -50, 62), busy("B", -70, 49), busy("C", -60, 80)];
    let d = pick(&all, &rules());
    assert_eq!(d.node.as_deref(), Some("B"));
    assert_eq!(d.why, Why::LessBusy { best: "A".into() });
    assert_eq!(d.ranked, ["B", "A", "C"], "the crowded ones are next");
    // Only weakly heard, all crowded, or the owner goes by signal only.
    for (all, rules) in [
        ([busy("A", -50, 62), busy("B", -76, 0)], rules()),
        ([busy("A", -50, 62), busy("B", -60, 50)], rules()),
        (
            [busy("A", -50, 62), busy("B", -60, 0)],
            Rules {
                crowded: None,
                ..rules()
            },
        ),
    ] {
        assert_eq!(pick(&all, &rules).node.as_deref(), Some("A"));
    }
}

#[test]
fn the_last_node_stays_unless_another_beats_it_by_the_margin() {
    let r = rules();
    let near = [heard("A", -60, true), heard("B", -64, true)];
    let d = choose(&near, Some("B"), &r);
    assert_eq!(d.node.as_deref(), Some("B"));
    assert_eq!(d.why, Why::KeptLast { best: "A".into() });
    assert_eq!(d.ranked, vec!["B", "A"]);
    let far = [heard("A", -58, true), heard("B", -64, true)];
    assert_eq!(
        choose(&far, Some("B"), &r).node.as_deref(),
        Some("A"),
        "6 dB better"
    );
    let off = Rules {
        prefer_last: false,
        ..rules()
    };
    assert_eq!(choose(&near, Some("B"), &off).node.as_deref(), Some("A"));
    assert_eq!(choose(&near, None, &r).why, Why::Strongest);
}

#[test]
fn plugged_in_nodes_win_over_wifi_while_they_hear_it_well_enough() {
    let r = rules();
    // A Wi-Fi node hears it best; a USB node hears it at -70.
    let heard_now = [heard("WIFI", -50, false), heard("USB", -70, true)];
    let plain = choose_preferring(&heard_now, None, &r, None);
    assert_eq!(plain.node.as_deref(), Some("WIFI"), "no preference");
    let d = choose_preferring(&heard_now, None, &r, Some(-75));
    assert_eq!(d.node.as_deref(), Some("USB"));
    assert_eq!(
        d.why,
        Why::Wired {
            best: "WIFI".into()
        }
    );
    assert_eq!(d.ranked, vec!["USB", "WIFI"], "Wi-Fi next if it fails");
    // Under the level: the strongest, as without it.
    let d = choose_preferring(&heard_now, None, &r, Some(-65));
    assert_eq!(d.node.as_deref(), Some("WIFI"));
    assert_eq!(d.why, Why::Strongest);
    // The corrections count, and a skipped USB node doesn't.
    let mut skipped = heard("USB", -60, true);
    skipped.skip = Some("full");
    let d = choose_preferring(&[heard("WIFI", -50, false), skipped], None, &r, Some(-75));
    assert_eq!(d.node.as_deref(), Some("WIFI"));
    // Among USB nodes, the usual rules: the last one within the margin.
    let two = [
        heard("WIFI", -40, false),
        heard("U1", -60, true),
        heard("U2", -63, true),
    ];
    let d = choose_preferring(&two, Some("U2"), &r, Some(-75));
    assert_eq!(d.node.as_deref(), Some("U2"));
    assert_eq!(d.ranked, vec!["U2", "U1", "WIFI"]);
    // Per kind: only the kinds set.
    let wired = Wired {
        controllers: Some(-75),
        ..Wired::default()
    };
    assert_eq!(wired.for_kind(Kind::Controller), Some(-75));
    assert_eq!(wired.for_kind(Kind::Mouse), None);
    assert_eq!(wired.for_kind(Kind::Unknown), None);
    let roaming = Roaming {
        wired_mice: true,
        wired_mice_dbm: -80,
        ..Roaming::default()
    };
    let from = Rules::from_settings(&roaming).wired;
    assert_eq!((from.mice, from.controllers), (Some(-80), None));
}

#[test]
fn ties_go_to_the_last_node_then_usb() {
    let r = Rules {
        margin_db: 0,
        ..rules()
    };
    let tie = [
        heard("A", -60, false),
        heard("B", -60, true),
        heard("C", -60, false),
    ];
    assert_eq!(choose(&tie, Some("C"), &r).node.as_deref(), Some("C"));
    assert_eq!(
        choose(&tie, None, &r).node.as_deref(),
        Some("B"),
        "USB over Wi-Fi"
    );
    let mut skipped = tie.clone();
    skipped[1].skip = Some("full");
    skipped[2].skip = Some("Bluetooth off");
    let d = choose(&skipped, Some("C"), &r);
    assert_eq!((d.node.as_deref(), d.why), (Some("A"), Why::Only));
    for h in &mut skipped {
        h.skip = Some("refused it");
    }
    assert_eq!(choose(&skipped, None, &r).node, None);
}

#[test]
fn another_servers_node_is_chosen_like_one_of_ours() {
    let t0 = Instant::now();
    let r = rules();
    let mut rooms = Rooms::default();
    rooms.node_hello("A", [0, 11, 0]);
    // B is the other server's: it reported here with how it is.
    rooms.remote_node("B", "RC2", view(0), t0);
    assert!(rooms.capable("B"));
    assert!(rooms.advert("A", 0, PAD, -90, false, t0));
    assert!(rooms.advert("B", 0, PAD, -55, false, t0));
    let mut all = views(&[("A", view(0))]);
    all.extend(rooms.remote_views(t0));
    let decided = rooms.tick(t0, &r, &all);
    assert_eq!(decided.len(), 1, "both reported: decided at once");
    assert_eq!(decided[0].node.as_deref(), Some("B"));
    assert_eq!(rooms.remote_server("B").as_deref(), Some("RC2"));
    assert_eq!(rooms.remote_server("A"), None);
    // It connected there: B is the last node for the next choice.
    rooms.connected("B", PAD, t0);
    assert!(rooms.advert("A", 0, PAD, -60, false, t0 + Duration::from_secs(60)));
    assert!(rooms.advert("B", 0, PAD, -63, false, t0 + Duration::from_secs(60)));
    let later = t0 + Duration::from_secs(60);
    let mut all = views(&[("A", view(0))]);
    all.extend(rooms.remote_views(t0 + Duration::from_secs(5)));
    rooms.remote_node("B", "RC2", view(0), later);
    let decided = rooms.tick(later, &r, &all);
    assert_eq!(
        decided[0].node.as_deref(),
        Some("B"),
        "kept: A isn't 6 dB better"
    );
    // A CONNECT nobody answers is given up on, and said.
    assert!(rooms.take_gave_up().is_empty());
    rooms.tick(later + CONNECT_GIVE_UP, &r, &all);
    assert_eq!(rooms.take_gave_up(), vec![(PAD, "B".to_owned())]);
    // A server's node that stopped reporting drops out.
    assert!(rooms
        .remote_views(later + REMOTE_NODE_FRESH + Duration::from_secs(1))
        .is_empty());
}

#[test]
fn another_servers_quiet_node_is_waited_for() {
    let t0 = Instant::now();
    let r = rules();
    let node = json!({"serial": "B", "name": "Desk", "plugged_in": true, "link": "usb",
            "firmware": "0.11.18", "bluetooth": {"enabled": true},
            "devices": 1, "max_devices": 5});
    let (serial, listed) = listed_view(&node).unwrap();
    assert_eq!(serial, "B");
    assert!(listed.usb && !listed.full);
    let with = |key: &str, value: Value| {
        let mut node = node.clone();
        node[key] = value;
        listed_view(&node)
    };
    assert!(with("devices", json!(5)).unwrap().1.full);
    assert!(with("plugged_in", json!(false)).is_none());
    assert!(with("bluetooth", json!({"enabled": false})).is_none());

    let mut rooms = Rooms::default();
    rooms.node_hello("A", [0, 11, 0]);
    rooms.remote_listed("B");
    let all = views(&[("A", view(0)), ("B", listed)]);
    // This server's node hears it first; B hasn't reported for a while.
    rooms.advert("A", 0, PAD, -75, false, t0);
    assert!(rooms.tick(t0, &r, &all).is_empty(), "B is waited for");
    let soon = t0 + Duration::from_millis(30);
    rooms.remote_node("B", "RC2", view(0), soon);
    rooms.advert("B", 0, PAD, -55, false, soon);
    let decided = rooms.tick(soon, &r, &all);
    assert_eq!(decided[0].node.as_deref(), Some("B"), "the stronger one");
}

#[test]
fn a_burst_is_averaged_corrected_and_skips_busy_nodes() {
    let t0 = Instant::now();
    let r = rules();
    let mut rooms = Rooms::default();
    for n in ["A", "B", "C", "D", "E"] {
        rooms.node_hello(n, [0, 11, 0]);
    }
    assert!(rooms.advert("A", 0, PAD, -70, false, t0));
    assert!(
        rooms.advert("A", 0, PAD, -61, false, t0),
        "burst still open"
    );
    rooms.advert("B", 0, PAD, -60, false, t0);
    rooms.advert("C", 0, PAD, -40, false, t0);
    rooms.advert("D", 0, PAD, -45, false, t0);
    assert_eq!(rooms.next_due(&r), Some(t0 + r.window));
    let full = NodeView {
        full: true,
        ..view(0)
    };
    let off = NodeView {
        bluetooth_off: true,
        ..view(0)
    };
    // E could take it but never reports: the whole window is used.
    let v = views(&[
        ("A", view(5)),
        ("B", view(0)),
        ("C", full),
        ("D", off),
        ("E", view(0)),
    ]);
    assert!(
        rooms
            .tick(t0 + Duration::from_millis(100), &r, &v)
            .is_empty(),
        "window not over"
    );
    let decided = rooms.tick(t0 + r.window, &r, &v);
    assert_eq!(decided.len(), 1);
    let d = &decided[0];
    // A: (-70 - 61) / 2 = -65.5, rounded down -66, +5 = -61; B -60.
    assert_eq!((d.heard[0].average, d.heard[0].corrected), (-66, -61));
    assert_eq!(d.heard[2].skip, Some("full"));
    assert_eq!(d.heard[3].skip, Some("Bluetooth off"));
    assert_eq!(d.node.as_deref(), Some("B"));
    assert_eq!(
        d.connect(),
        Some((
            "B".into(),
            Message::Connect {
                address_type: 0,
                address: PAD
            }
        ))
    );
    let text = d.text("Xbox", &|n| format!("Room {n}"));
    assert!(
        text.contains("Room A -66 dBm (+5 dB correction: -61)"),
        "{text}"
    );
    assert!(text.ends_with("-> Room B (strongest signal)"), "{text}");
    // While the CONNECT is out, no new burst; connected: none either.
    assert!(!rooms.advert("A", 0, PAD, -50, false, t0 + r.window));
    rooms.connected("B", PAD, t0 + r.window);
    assert!(!rooms.advert("A", 0, PAD, -50, true, t0 + r.window));
    let (room, _) = rooms.json(&PAD, t0 + r.window, &|n| n.to_owned());
    assert_eq!(room["node"], "B");
    assert_eq!(room["readings"][0]["dbm"], -66);
    // The node that never reported it is listed too, with why.
    assert_eq!(room["unheard"].as_array().map(Vec::len), Some(1));
    assert_eq!(room["unheard"][0]["node"], "E");
    assert!(room["unheard"][0]["why"].is_string());
}

#[test]
fn a_node_chosen_by_hand_wins_and_others_wait_only_a_while() {
    let mut rooms = Rooms::default();
    for node in ["A", "B"] {
        rooms.node_hello(node, [0, 11, 0]);
    }
    let views = views(&[("A", view(0)), ("B", view(0))]);
    let rules = rules();
    let t0 = Instant::now();
    rooms.wish(PAD, "B", t0);
    // A alone hears it: it's kept waiting.
    assert!(rooms.advert("A", 0, PAD, -40, false, t0));
    assert!(rooms.tick(t0 + rules.window, &rules, &views).is_empty());
    // B hears it, far weaker, and takes it at once.
    let t1 = t0 + Duration::from_secs(1);
    rooms.advert("A", 0, PAD, -40, false, t1);
    rooms.advert("B", 0, PAD, -80, false, t1);
    let taken = rooms.tick(t1, &rules, &views);
    assert_eq!(
        (taken[0].node.as_deref(), &taken[0].why),
        (Some("B"), &Why::Asked)
    );
    // It came through A all the same: dropped again, until that's enough.
    assert!(
        !rooms.advert("A", 0, PAD, -40, false, t1),
        "a CONNECT is out"
    );
    let came = rooms.wish_connected("A", &PAD, true, t1);
    assert_eq!(came, Some(Came::Drop("B".into())));
    assert!(rooms.advert("A", 0, PAD, -40, false, t1), "heard at once");
    let came = rooms.wish_connected("B", &PAD, true, t1);
    assert_eq!(came, Some(Came::Met));
    assert_eq!(rooms.wish_connected("A", &PAD, true, t1), None, "met");
    // On another server's node, which only says it's connected.
    rooms.wish(PAD, "B", t1);
    rooms.connected("B", PAD, t1);
    assert_eq!(rooms.wish_connected("A", &PAD, true, t1), None, "met there");

    // Never heard by the wished node: through A after a while.
    rooms.connected("B", PAD, t1);
    rooms.wish(PAD, "B", t1);
    rooms.advert("A", 0, PAD, -40, false, t1);
    assert!(rooms.tick(t1 + rules.window, &rules, &views).is_empty());
    let t2 = t1 + rules.window + crate::web::through::WISH_ELSEWHERE;
    rooms.advert("A", 0, PAD, -40, false, t2);
    let t2 = t2 + rules.window;
    let taken = rooms.tick(t2, &rules, &views);
    assert_eq!(taken[0].node.as_deref(), Some("A"));
    // Said, so that A's server doesn't drop it: it had its own wish.
    assert_eq!(rooms.take_missed(), vec![(PAD, "B".to_owned())]);
    assert_eq!(rooms.wish_connected("A", &PAD, true, t2), None);
    let mut theirs = Rooms::default();
    theirs.wish(PAD, "B", t1);
    theirs.wish_missed(&PAD, "C", t2);
    theirs.wish_dropped(&PAD, "B");
    theirs.wish_dropped(&PAD, "B");
    let came = theirs.wish_connected("A", &PAD, true, t2);
    assert_eq!(came, Some(Came::Missed("B".into())), "dropped twice there");
    theirs.wish(PAD, "B", t1);
    theirs.wish_missed(&PAD, "B", t2);
    assert_eq!(theirs.wish_connected("A", &PAD, true, t2), None);
}

#[test]
fn a_node_chosen_by_hand_counts_again_once_its_refusal_is_over() {
    let mut rooms = Rooms::default();
    for node in ["A", "B"] {
        rooms.node_hello(node, [0, 11, 0]);
    }
    let views = views(&[("A", view(0)), ("B", view(0))]);
    let rules = rules();
    let t0 = Instant::now();
    rooms.wish(PAD, "B", t0);
    rooms.connect_failed("B", PAD, 5, t0, &views);
    let t1 = t0 + REFUSED_AFTER_FAILURE;
    rooms.advert("B", 0, PAD, -80, false, t1);
    let taken = rooms.tick(t1, &rules, &views);
    assert_eq!(
        (taken[0].node.as_deref(), &taken[0].why),
        (Some("B"), &Why::Asked)
    );
}

#[test]
fn a_failed_connect_tries_the_next_node_that_still_hears_it() {
    let t0 = Instant::now();
    let r = rules();
    let mut rooms = Rooms::default();
    let v = views(&[("A", view(0)), ("B", view(0)), ("C", view(0))]);
    rooms.advert("A", 0, PAD, -50, false, t0);
    rooms.advert("B", 0, PAD, -60, false, t0);
    rooms.advert("C", 0, PAD, -70, false, t0);
    let first = rooms.tick(t0 + r.window, &r, &v);
    assert_eq!(first[0].node.as_deref(), Some("A"));
    // B keeps hearing it; C doesn't any more.
    let t1 = t0 + Duration::from_secs(1);
    rooms.advert("B", 0, PAD, -60, false, t1);
    let next = rooms.connect_failed("A", PAD, 2, t1, &v).unwrap();
    assert_eq!((next.node.as_deref(), &next.why), (Some("B"), &Why::Next));
    let t2 = t0 + Duration::from_secs(3);
    assert!(
        rooms.connect_failed("B", PAD, 1, t2, &v).is_none(),
        "C is quiet"
    );
    // Both refused for a while: skipped in the next burst.
    rooms.advert("A", 0, PAD, -50, false, t2);
    rooms.advert("C", 0, PAD, -70, false, t2);
    let d = rooms.tick(t2 + r.window, &r, &v);
    assert_eq!(d[0].heard[0].skip, Some("refused it"));
    assert_eq!(d[0].node.as_deref(), Some("C"));
    // A weak-link drop refuses for its seconds.
    rooms.connected("C", PAD, t2 + r.window);
    rooms.link_weak("C", PAD, -88, 10, t2 + r.window);
    let (_, events) = rooms.json(&PAD, t2 + r.window, &|n| n.to_owned());
    assert_eq!(events[0]["kind"], "link_weak");
    assert_eq!(events[0]["seconds"], 10);
    assert_eq!(events[2]["status"], "the node is full");
}

#[test]
fn a_burst_is_decided_as_soon_as_every_node_that_could_take_it_has_reported() {
    let t0 = Instant::now();
    let r = rules();
    let soon = t0 + Duration::from_millis(5);
    let mut rooms = Rooms::default();
    for n in ["A", "B", "C", "D"] {
        rooms.node_hello(n, [0, 11, 0]);
    }
    rooms.node_hello("Old", [0, 10, 0]);
    let full = NodeView {
        full: true,
        ..view(0)
    };
    let off = NodeView {
        bluetooth_off: true,
        ..view(0)
    };
    // Old never reports (it connects by itself), C is full and D is off:
    // only A and B are waited for.
    let v = views(&[
        ("A", view(0)),
        ("B", view(0)),
        ("C", full),
        ("D", off),
        ("Old", view(0)),
    ]);
    assert!(rooms.advert("A", 0, PAD, -70, false, t0));
    assert!(rooms.tick(soon, &r, &v).is_empty(), "B hasn't reported");
    assert!(rooms.advert("B", 0, PAD, -50, false, soon));
    let decided = rooms.tick(soon, &r, &v);
    assert_eq!(decided.len(), 1, "long before the window ends");
    assert_eq!(decided[0].node.as_deref(), Some("B"));
    // One node: its first report decides.
    let mut rooms = Rooms::default();
    rooms.node_hello("A", [0, 11, 0]);
    let v = views(&[("A", view(0))]);
    rooms.advert("A", 0, PAD, -70, false, t0);
    let decided = rooms.tick(t0, &r, &v);
    assert_eq!(
        (decided[0].node.as_deref(), &decided[0].why),
        (Some("A"), &Why::Only)
    );
}

/// Two nodes, "FAR" and "NEAR" (which may be left silent).
fn far_and_near() -> (Rooms, BTreeMap<String, NodeView>, Instant) {
    let mut rooms = Rooms::default();
    rooms.node_hello("FAR", [0, 14, 8]);
    rooms.node_hello("NEAR", [0, 14, 8]);
    let v = views(&[("FAR", view(0)), ("NEAR", view(10))]);
    (rooms, v, Instant::now())
}

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn with_only_a_weak_reading_a_silent_node_is_waited_for() {
    let r = rules();
    let (mut rooms, v, start) = far_and_near();
    rooms.advert("FAR", 0, PAD, -88, false, start);
    assert!(rooms.tick(start + ms(150), &r, &v).is_empty());
    assert_eq!(rooms.next_due(&r), Some(start + ms(1650)), "no busy loop");
    // Still weak: still waiting. NEAR reports: decided at once.
    rooms.advert("FAR", 0, PAD, -86, false, start + ms(300));
    assert!(rooms.tick(start + ms(300), &r, &v).is_empty());
    rooms.advert("NEAR", 0, PAD, -60, false, start + ms(400));
    let out = rooms.tick(start + ms(400), &r, &v);
    assert_eq!(out[0].node.as_deref(), Some("NEAR"));

    // Nobody else hears it: the weak node has it in the end.
    let (mut rooms, v, start) = far_and_near();
    rooms.advert("FAR", 0, PAD, -88, false, start);
    assert!(rooms.tick(start + ms(150), &r, &v).is_empty());
    assert!(rooms.tick(start + ms(1649), &r, &v).is_empty());
    let out = rooms.tick(start + ms(1650), &r, &v);
    assert_eq!(out[0].node.as_deref(), Some("FAR"));
    let text = out[0].text("Pad", &|n| n.to_owned());
    assert_eq!(
            text,
            "Pad: FAR -88 dBm; NEAR didn't hear it within 1650 ms -> FAR (the only node that could take it)"
        );
    // NEAR hears it after all: noted once.
    for _ in 0..2 {
        rooms.advert("NEAR", 0, PAD, -58, false, start + ms(1880));
    }
    let late = rooms.take_late();
    assert_eq!(late.len(), 1);
    assert_eq!((late[0].node.as_str(), late[0].after), ("NEAR", ms(230)));
}

#[test]
fn a_well_heard_device_or_a_node_that_cant_take_it_is_not_waited_for() {
    let r = rules();
    let (mut rooms, v, start) = far_and_near();
    rooms.advert("FAR", 0, PAD, -75, false, start);
    assert_eq!(rooms.tick(start + ms(150), &r, &v).len(), 1, "well heard");

    // Turned off in the settings.
    let off = Rules {
        weak_wait: Duration::ZERO,
        ..rules()
    };
    let (mut rooms, v, start) = far_and_near();
    rooms.advert("FAR", 0, PAD, -88, false, start);
    assert_eq!(rooms.tick(start + ms(150), &off, &v).len(), 1);

    let full = NodeView {
        full: true,
        ..view(0)
    };
    let off = NodeView {
        bluetooth_off: true,
        ..view(0)
    };
    for near in [full, off] {
        let (mut rooms, _, start) = far_and_near();
        let v = views(&[("FAR", view(0)), ("NEAR", near)]);
        rooms.advert("FAR", 0, PAD, -88, false, start);
        assert_eq!(rooms.tick(start, &r, &v).len(), 1);
    }
}

#[test]
fn a_long_wait_in_vain_is_not_repeated_at_the_next_press() {
    let r = rules();
    let (mut rooms, v, start) = far_and_near();
    rooms.advert("FAR", 0, PAD, -88, false, start);
    rooms.tick(start + ms(150), &r, &v);
    assert_eq!(rooms.tick(start + ms(1650), &r, &v).len(), 1);
    let failed = start + ms(6650);
    rooms.connect_failed("FAR", PAD, FAILED_TIMED_OUT, failed, &v);
    // Had NEAR heard it since, the next press would wait for it again.
    let (mut other, v2, start2) = far_and_near();
    other.advert("FAR", 0, PAD, -88, false, start2);
    other.tick(start2 + ms(150), &r, &v2);
    other.tick(start2 + ms(1650), &r, &v2);
    other.advert("NEAR", 0, PAD, -58, false, start2 + ms(2000));
    let failed2 = start2 + ms(6650);
    other.connect_failed("FAR", PAD, FAILED_TIMED_OUT, failed2, &v2);
    other.advert("FAR", 0, PAD, -88, false, failed2 + ms(2000));
    assert!(other.tick(failed2 + ms(2150), &r, &v2).is_empty());
    // The next press is decided at the window.
    let press = failed + ms(1000);
    rooms.advert("FAR", 0, PAD, -88, false, press);
    assert_eq!(rooms.tick(press + ms(150), &r, &v).len(), 1);
    // Once it has connected, weak readings are waited on again.
    rooms.connected("FAR", PAD, press + ms(400));
    let later = press + ms(2000);
    rooms.advert("FAR", 0, PAD, -88, false, later);
    assert!(rooms.tick(later + ms(150), &r, &v).is_empty());
}

#[test]
fn a_chosen_node_that_hears_the_device_again_has_lost_it() {
    let r = rules();
    let (mut rooms, v, start) = far_and_near();
    rooms.advert("FAR", 0, PAD, -70, false, start);
    assert_eq!(rooms.tick(start + ms(150), &r, &v).len(), 1);
    // A reading that was still on its way says nothing.
    assert!(!rooms.advert("FAR", 0, PAD, -70, false, start + ms(400)));
    assert!(rooms.take_fell_through().is_empty());
    // Later, it does: chosen again without waiting to give up.
    let again = start + ms(2150);
    assert!(rooms.advert("FAR", 0, PAD, -70, false, again));
    let lost = rooms.take_fell_through();
    assert_eq!(lost, vec![(PAD, "FAR".to_owned(), ms(2000))]);
    assert_eq!(rooms.tick(again + ms(150), &r, &v).len(), 1);
    assert!(rooms.take_gave_up().is_empty());
}

#[test]
fn a_node_that_timed_out_is_skipped_only_from_the_second_time_in_a_row() {
    let t0 = Instant::now();
    let r = rules();
    let mut rooms = Rooms::default();
    let v = views(&[("A", view(0)), ("B", view(0))]);
    let press = |rooms: &mut Rooms, at: Instant| {
        rooms.advert("A", 0, PAD, -50, false, at);
        rooms.advert("B", 0, PAD, -70, false, at);
        rooms.tick(at + r.window, &r, &v)[0].node.clone()
    };
    // The device went quiet before A reached it: A is still the best
    // choice for the next press.
    assert_eq!(press(&mut rooms, t0).as_deref(), Some("A"));
    let t1 = t0 + Duration::from_secs(5);
    assert!(rooms
        .connect_failed("A", PAD, FAILED_TIMED_OUT, t1, &v)
        .is_none());
    assert_eq!(press(&mut rooms, t1).as_deref(), Some("A"));
    // Twice in a row: B gets its turn.
    let t2 = t1 + Duration::from_secs(5);
    rooms.connect_failed("A", PAD, FAILED_TIMED_OUT, t2, &v);
    assert_eq!(press(&mut rooms, t2).as_deref(), Some("B"));
    // A connection starts the count again.
    let t3 = t2 + REFUSED_AFTER_FAILURE + Duration::from_secs(1);
    rooms.connected("B", PAD, t3);
    assert_eq!(press(&mut rooms, t3).as_deref(), Some("A"));
    let t4 = t3 + Duration::from_secs(5);
    rooms.connect_failed("A", PAD, FAILED_TIMED_OUT, t4, &v);
    assert_eq!(press(&mut rooms, t4).as_deref(), Some("A"));
}

#[test]
fn another_servers_node_counts_only_while_it_can_take_a_device() {
    let node = |firmware: &str, plugged_in: bool, enabled: Value| {
        json!({ "firmware": firmware, "plugged_in": plugged_in,
                    "bluetooth": { "enabled": enabled } })
    };
    assert!(takes_devices(&node("0.11.18", true, json!(true))));
    assert!(takes_devices(&node("0.12.0", true, Value::Null)));
    assert!(!takes_devices(&node("0.10.3", true, json!(true))));
    assert!(!takes_devices(&node("0.11.18", false, json!(true))));
    assert!(!takes_devices(&node("0.11.18", true, json!(false))));
    assert!(!takes_devices(&json!({ "plugged_in": true })));
}

#[test]
fn handoffs_are_remembered_for_the_grace_period() {
    let t0 = Instant::now();
    let mut rooms = Rooms::default();
    assert!(!rooms.handed_off_recently(&PAD, t0));
    rooms.handoff("A", PAD, -82, 30, t0);
    assert!(rooms.handed_off_recently(&PAD, t0 + Duration::from_secs(2)));
    assert!(!rooms.handed_off_recently(&PAD, t0 + Duration::from_secs(6)));
}

#[test]
fn room_settings_are_sent_once_and_only_where_they_differ() {
    let mut roaming = Roaming::default();
    let wanted = wanted_settings(&roaming);
    assert_eq!(
        Message::NodeSettings(wanted.clone()).encode().unwrap(),
        [0x04, 1, 0xAB, 0x05, 1, 10, 0x06, 1, 0, 0x07, 1, 3, 0x08, 1, 30, 0x0E, 1, 0x0F],
        "handoff off: key 6 is 0; every kind moves by default"
    );
    roaming.handoff = true;
    assert_eq!(
        wanted_settings(&roaming)[2],
        NodeSetting::byte(setting::HANDOFF_BELOW, 0xB0)
    );
    let mut rooms = Rooms::default();
    let listed = vec![
        NodeSetting::byte(setting::MAX_DEVICES, 8),
        NodeSetting::byte(setting::WEAK_LINK_BELOW, 0xAB),
        NodeSetting::byte(setting::REFUSE_FOR, 20),
    ];
    assert!(
        rooms.settings_for("A", &listed, &wanted).is_none(),
        "not 0.11"
    );
    rooms.node_hello("A", [0, 11, 0]);
    let send = rooms.settings_for("A", &listed, &wanted);
    assert_eq!(
        send,
        Some(Message::NodeSettings(vec![NodeSetting::byte(
            setting::REFUSE_FOR,
            10
        )])),
        "only listed keys that differ"
    );
    assert!(
        rooms.settings_for("A", &listed, &wanted).is_none(),
        "not again"
    );
    rooms.settings_changed();
    assert!(rooms.settings_for("A", &listed, &wanted).is_some());
}

#[test]
fn the_kind_switches_make_key_0x0e() {
    let roaming = Roaming {
        handoff_keyboards: false,
        handoff_other: false,
        ..Roaming::default()
    };
    assert_eq!(
        wanted_settings(&roaming).last(),
        Some(&NodeSetting::byte(setting::HANDOFF_KINDS, 0x05)),
        "mice and controllers"
    );
}

#[test]
fn overrides_go_once_a_session_to_nodes_that_move_by_kind() {
    let choices = vec![
        ("3C:FA:06:00:00:C2".to_owned(), MoveChoice::Never),
        ("28:CD:C1:00:00:A1".to_owned(), MoveChoice::Always),
        ("not an address".to_owned(), MoveChoice::Always),
    ];
    let wanted = wanted_overrides(&choices);
    assert_eq!(
        wanted,
        vec![
            HandoffOverride {
                address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
                choice: 1
            },
            HandoffOverride {
                address: PAD,
                choice: 2
            },
        ],
        "in address order, bad addresses skipped"
    );
    let mut rooms = Rooms::default();
    assert!(
        rooms.overrides_for("A", true, &wanted).is_none(),
        "not 0.11"
    );
    rooms.node_hello("A", [0, 11, 17]);
    assert!(
        rooms.overrides_for("A", false, &wanted).is_none(),
        "doesn't list key 0x0E"
    );
    rooms.node_hello("A", [0, 11, 18]);
    assert_eq!(
        rooms.overrides_for("A", true, &[]),
        Some(Message::HandoffOverrides(Vec::new())),
        "the first list of a session goes even if empty"
    );
    assert!(rooms.overrides_for("A", true, &[]).is_none(), "not again");
    assert_eq!(
        rooms.overrides_for("A", true, &wanted),
        Some(Message::HandoffOverrides(wanted.clone())),
        "a changed list goes at once"
    );
    rooms.node_hello("A", [0, 11, 18]);
    assert!(
        rooms.overrides_for("A", true, &wanted).is_some(),
        "again in a new session"
    );
    let many: Vec<(String, MoveChoice)> = (0..40)
        .map(|i| (format!("28:CD:C1:00:00:{i:02X}"), MoveChoice::Never))
        .collect();
    assert_eq!(wanted_overrides(&many).len(), MAX_HANDOFF_OVERRIDES);
}

#[test]
fn an_adverts_node_is_seen_as_when_every_node_is() {
    let logs = std::sync::Arc::new(crate::web::logs::LogRing::default());
    let shared = Shared::new(crate::web::settings::Config::default(), None, logs);
    for serial in ["A1", "B2"] {
        let (outputs, _) = mpsc::channel();
        shared.node_attached(serial, outputs);
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, [0, 11, 18], 1, 4);
    }
    shared.config().set_node_name("B2", Some("Den"));
    shared.config().set_node_signal_offset("B2", -3);
    // A link to another server isn't a node that could take a device.
    let (link, _) = mpsc::channel();
    shared.node_attached("RCE221F333038B00", link);
    let all = shared.own_node_views();
    assert_eq!(all.len(), 2);
    // The owner's name tells two of the same controller apart.
    shared
        .model()
        .remembered
        .insert(address_text(&PAD), "Xbox".into());
    assert_eq!(shared.device_label(&PAD), "Xbox");
    shared
        .config()
        .devices
        .entry(address_text(&PAD))
        .or_default()
        .name = Some("Galaxy".into());
    assert_eq!(shared.device_label(&PAD), "Galaxy");
    assert_eq!(shared.connected_view("B2").as_ref(), all.get("B2"));
    assert_eq!(all["B2"].offset_db, -3);
    assert_eq!(shared.connected_view("C3"), None, "not connected");
}
