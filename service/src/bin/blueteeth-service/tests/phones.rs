//! Phones that play as controllers: on the server whose code they scanned,
//! and moved to another.

use std::time::Instant;

use blueteeth::hex::address as bytes;
use blueteeth::server::Server;
use blueteeth::web::guests::{Allows, Guests, Pad, PadHost};
use blueteeth::xbox360::{button, State};
use serde_json::json;

use super::servers::{wait_until, Computer};
use crate::guest_pads::GuestPads;

const HELD: State = State {
    buttons: button::A | button::DPAD_LEFT,
    left_trigger: 0,
    right_trigger: 255,
    left_x: 1000,
    left_y: -2000,
    right_x: 0,
    right_y: 0,
};

/// Whether the phone at `address` plays on `c`, with [`HELD`] arriving there.
fn plays_on(c: &Computer, address: &str) -> bool {
    let device = c.device(&bytes(address).unwrap());
    device.is_some_and(|d| d.connected && d.plays_on.is_none() && d.controls == Some(HELD))
}

#[test]
fn a_phone_is_a_controller_like_any_other_and_gone_when_it_leaves() {
    let main = Computer::new("phmain", true);
    let desk = Computer::new("phdesk", true);
    let hub = |c: &Computer| c.shared().computers().clone();
    let (code, _) = hub(&main).open_code().unwrap();
    hub(&desk).join(main.listener.local_addr(), &code).unwrap();
    let desk_id = hub(&desk).this().0;
    // Where devices play by default doesn't move a phone off the PC whose
    // code it scanned.
    main.settings(&json!({"computers": {"default": desk_id}}));

    let host = GuestPads::new(&Server::new(), &main.options);
    wait_until("the desk can be played on", || host.places().len() == 2);
    assert!(host.ready().is_ok() && host.allowed());
    let pad: Box<dyn Pad> = host.plug_pad("Ana").unwrap();
    let address = pad.address();
    wait_until("it plays here", || {
        pad.send(&HELD);
        plays_on(&main, &address)
    });
    wait_until("it's player 1", || pad.player() == Some(1));
    assert_eq!(pad.place().as_deref(), Some("this"));
    let state = main.shared().state_now();
    let listed = |state: &serde_json::Value| {
        let all = state["devices"].as_array().unwrap();
        all.iter()
            .find(|d| d["address"] == address.as_str())
            .cloned()
    };
    let shown = listed(&state).unwrap();
    assert_eq!(
        (&shown["label"], &shown["phone"]),
        (&json!("Ana\u{2019}s phone"), &json!(true))
    );
    let nodes = state["nodes"].as_array().unwrap();
    assert!(nodes.iter().all(|n| n["computer"] == true), "no board");
    wait_until("the desk's window lists it", || {
        listed(&desk.shared().state_now()).is_some_and(|d| d["held_by"].is_object())
    });

    pad.play_at(&desk_id).unwrap();
    wait_until("it plays on the desk", || {
        pad.send(&HELD);
        plays_on(&desk, &address)
    });
    assert!(!plays_on(&main, &address));
    wait_until("it knows where it plays, and its number there", || {
        pad.place().as_deref() == Some(desk_id.as_str()) && pad.player() == Some(1)
    });

    // Identify there rumbles it.
    desk.shared().identify_device(&address).unwrap();
    wait_until("it rumbles", || pad.rumble().0 > 100);
    wait_until("and stops", || pad.rumble() == (0, 0));

    drop(pad);
    wait_until("it's in no list, and nothing is kept of it", || {
        let gone = |c: &Computer| {
            listed(&c.shared().state_now()).is_none()
                && !c.shared().config().devices.contains_key(&address)
                && !c.shared().model().remembered.contains_key(&address)
        };
        gone(&main) && gone(&desk)
    });

    // The switch in the settings.
    let guests = std::sync::Arc::new(Guests::default());
    Guests::start(&guests, Box::new(host));
    assert!(guests.invite(Allows::default(), Instant::now()).is_ok());
    main.settings(&json!({"network": {"phone_controllers": false}}));
    assert!(guests.invite(Allows::default(), Instant::now()).is_err());
    main.close();
    desk.close();
}
