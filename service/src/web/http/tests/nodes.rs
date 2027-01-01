//! Requests about nodes, devices and rooms, as far as the messages nodes get.

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use serde_json::{json, Value};

use super::{answer, body, request, window, AUTH, PORT, TOKEN};
use crate::tunnel::message::{setting, Message, WifiPassword};
use crate::web::http::answers::Reply;
use crate::web::http::routes::{route, Route};
use crate::web::http::{Answer, Window};
use crate::web::lan;
use crate::web::logs::LogRing;
use crate::web::settings::Config;
use crate::web::Shared;

#[test]
fn a_join_code_is_shown_once_and_never_in_the_state() {
    let w = window();
    let open = answer(w.handle(&request("POST", "/api/v1/computers/join-code", &[AUTH], "")));
    assert_eq!(open.status, 200);
    let code = body(&open)["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 24, "{code}");
    let state = answer(w.handle(&request("GET", "/api/v1/state", &[AUTH], "")));
    let text = String::from_utf8(state.body.clone()).unwrap();
    assert!(!text.contains(&code) && !text.contains(&code.replace('-', "")));
    let state = body(&state);
    assert!(state["computers"]["join"]["open_s"].as_u64().unwrap() > 590);
    assert_eq!(state["features"]["computers"], true);
    assert_eq!(state["computers"]["this"]["role"], "alone");

    // Bad requests, and no access without the window's token.
    let bad = request(
        "POST",
        "/api/v1/computers",
        &[AUTH],
        r#"{"code":"nope","address":"10.0.0.1"}"#,
    );
    assert_eq!(answer(w.handle(&bad)).status, 400);
    let host = request(
        "POST",
        "/api/v1/computers",
        &[AUTH],
        r#"{"code":"KQ7M-2XPA-9RTV-HC4D-W8NB","address":"pc.invalid"}"#,
    );
    let not_found = answer(w.handle(&host));
    assert_eq!(not_found.status, 409, "a name is looked up");
    assert!(String::from_utf8_lossy(&not_found.body).contains("No server called pc.invalid"));
    let not_a_name = request(
        "POST",
        "/api/v1/computers",
        &[AUTH],
        r#"{"code":"KQ7M-2XPA-9RTV-HC4D-W8NB","address":"desk pc"}"#,
    );
    assert_eq!(answer(w.handle(&not_a_name)).status, 400);
    let gone = request("DELETE", "/api/v1/computers/RC00112233445566", &[AUTH], "");
    assert_eq!(answer(w.handle(&gone)).status, 404);
    let stranger = request("POST", "/api/v1/computers/join-code", &[], "");
    assert_eq!(answer(w.handle(&stranger)).status, 401);

    let close = request("DELETE", "/api/v1/computers/join-code", &[AUTH], "");
    assert_eq!(answer(w.handle(&close)).status, 200);
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    assert!(state["computers"]["join"]["open_s"].is_null());
}

#[test]
fn removing_a_node_and_naming_a_server_are_refused_where_they_should_be() {
    use crate::web::lan::{lan_allowed, local_only, role_allows, Role};
    use crate::web::model::Link;
    let w = window();
    let call = |method: &str, path: &str, body: &str| {
        answer(w.handle(&request(method, path, &[AUTH], body)))
    };
    let text = |a: &Answer| String::from_utf8_lossy(&a.body).into_owned();
    let forget = "/api/v1/nodes/2307530000006681/forget";

    // Only with the window's token, only by POST, never a stranger's name.
    assert_eq!(
        answer(w.handle(&request("POST", forget, &[], ""))).status,
        401
    );
    assert_eq!(call("GET", forget, "").status, 405);
    assert_eq!(call("POST", "/api/v1/nodes/AB12/forget", "").status, 404);
    assert_eq!(
        call("POST", "/api/v1/nodes/RC00112233445566/forget", "").status,
        400
    );
    assert_eq!(call("POST", "/api/v1/nodes/../forget", "").status, 404);

    // On USB: told to unplug it, and nothing is touched.
    w.shared().model().node_found("2307530000006681", Link::Usb);
    let usb = call("POST", forget, "");
    assert_eq!(usb.status, 409);
    assert!(text(&usb).contains("Unplug the node"), "{}", text(&usb));
    assert_eq!(w.shared().model().nodes.len(), 1);
    // Offline: removed, and gone from the state.
    w.shared().model().node_stopped("2307530000006681");
    assert_eq!(call("POST", forget, "").status, 200);
    assert!(body(&call("GET", "/api/v1/state", ""))["nodes"]
        .as_array()
        .unwrap()
        .is_empty());

    // Server names.
    let name = "/api/v1/computers/RC00112233445566/name";
    assert_eq!(
        call("POST", name, r#"{"name":"Den"}"#).status,
        404,
        "no such server"
    );
    assert_eq!(call("POST", name, "").status, 400);
    assert_eq!(call("POST", name, r#"{"name":"Desk\u0007"}"#).status, 400);
    assert_eq!(
        call("POST", name, &format!(r#"{{"name":"{}"}}"#, "x".repeat(65))).status,
        400
    );

    // From a phone: only an admin, and not the server's name at all.
    let node = "/api/v1/nodes/2307530000006681/forget";
    assert!(lan_allowed("POST", node) && role_allows(Role::Admin, "POST", node));
    assert!(!role_allows(Role::Operator, "POST", node));
    assert!(!role_allows(Role::ReadOnly, "POST", node));
    assert!(local_only(name));
}

#[test]
fn routes() {
    assert_eq!(route("GET", "/api/v1/state"), Route::State);
    assert_eq!(route("POST", "/api/v1/state"), Route::WrongMethod);
    assert_eq!(route("GET", "/api/v1/log?after=12"), Route::Log(12));
    assert_eq!(route("GET", "/api/v1/log"), Route::Log(0));
    assert_eq!(route("PATCH", "/api/v1/settings"), Route::PatchSettings);
    assert_eq!(
        route("PATCH", "/api/v1/devices/aa:bb:cc:dd:ee:ff"),
        Route::PatchDevice("AA:BB:CC:DD:EE:FF".into())
    );
    assert_eq!(route("PATCH", "/api/v1/devices/nope"), Route::NotFound);
    assert_eq!(
        route("POST", "/api/v1/devices/aa:BB:CC:DD:EE:FF/forget"),
        Route::ForgetDevice("AA:BB:CC:DD:EE:FF".into())
    );
    assert_eq!(
        route("POST", "/api/v1/devices/nope/forget"),
        Route::NotFound
    );
    assert_eq!(route("POST", "/api/v1/scan"), Route::StartScan);
    assert_eq!(route("DELETE", "/api/v1/scan"), Route::StopScan);
    assert_eq!(route("DELETE", "/api/v1/scan/results"), Route::ClearScan);
    assert_eq!(route("GET", "/api/v1/scan/results"), Route::WrongMethod);
    assert_eq!(route("POST", "/api/v1/pair"), Route::Pair);
    assert_eq!(route("DELETE", "/api/v1/pair"), Route::DismissPair);
    assert_eq!(route("POST", "/api/v1/pair/input"), Route::PairInput);
    assert_eq!(route("GET", "/api/v1/pair/input"), Route::WrongMethod);
    assert_eq!(
        route("POST", "/api/v1/nodes/N1/settings"),
        Route::NodeSettings("N1".into())
    );
    assert_eq!(
        route("POST", "/api/v1/nodes/N1/identify"),
        Route::IdentifyNode("N1".into())
    );
    assert_eq!(
        route("POST", "/api/v1/nodes/N1/restart"),
        Route::RestartNode("N1".into())
    );
    assert_eq!(route("POST", "/api/v1/nodes/a.b/restart"), Route::NotFound);
    assert_eq!(
        route("POST", "/api/v1/nodes/N1/identity"),
        Route::NodeIdentity("N1".into())
    );
    assert_eq!(
        route("GET", "/api/v1/nodes/N1/identity"),
        Route::WrongMethod
    );
    assert_eq!(route("POST", "/api/v1/nodes/a.b/identity"), Route::NotFound);
    assert_eq!(
        route("POST", "/api/v1/nodes/2307/update"),
        Route::UpdateNode("2307".into())
    );
    assert_eq!(
        route("POST", "/api/v1/boards/e/flash"),
        Route::FlashBoard("E".into())
    );
    assert_eq!(route("GET", "/api/v1/boards/E/flash"), Route::WrongMethod);
    assert_eq!(route("POST", "/api/v1/boards/E:/flash"), Route::NotFound);
    assert_eq!(route("POST", "/api/v1/boards/../flash"), Route::NotFound);
    assert_eq!(route("GET", "/api/v1/pair"), Route::WrongMethod);
    assert_eq!(route("GET", "/api/v1/events"), Route::Events);
    assert_eq!(
        route("GET", "/api/v1/signal?device=aa:bb:cc:dd:ee:ff"),
        Route::Signal(Some("AA:BB:CC:DD:EE:FF".into()))
    );
    assert_eq!(
        route("GET", "/api/v1/signal?device=AA%3ABB%3acc%3ADD%3AEE%3AFF"),
        Route::Signal(Some("AA:BB:CC:DD:EE:FF".into()))
    );
    assert_eq!(route("GET", "/api/v1/signal"), Route::Signal(None));
    assert_eq!(
        route("GET", "/api/v1/signal?device=nope"),
        Route::Signal(None)
    );
    assert_eq!(route("POST", "/api/v1/signal"), Route::WrongMethod);
    assert_eq!(route("GET", "/api/v1/other"), Route::NotFound);
    assert!(matches!(route("GET", "/?token=x"), Route::Asset(a) if a.path == "/index.html"));
    assert!(matches!(route("GET", "/pages/log.js"), Route::Asset(_)));
    assert_eq!(route("POST", "/index.html"), Route::WrongMethod);
    assert_eq!(route("GET", "/secret.txt"), Route::NotFound);
}

#[test]
fn settings_round_trip_and_bad_changes_are_refused() {
    let w = window();
    let patched = answer(w.handle(&request(
        "PATCH",
        "/api/v1/settings",
        &[AUTH],
        r#"{"general":{"theme":"light"}}"#,
    )));
    assert_eq!(patched.status, 200);
    assert_eq!(body(&patched)["applies"], "now");
    let got = answer(w.handle(&request("GET", "/api/v1/settings", &[AUTH], "")));
    assert_eq!(body(&got)["general"]["theme"], "light");

    let bad = answer(w.handle(&request(
        "PATCH",
        "/api/v1/settings",
        &[AUTH],
        r#"{"general":{"theme":"purple"}}"#,
    )));
    assert_eq!(bad.status, 400);
    assert!(body(&bad)["error"]
        .as_str()
        .unwrap()
        .contains("general.theme"));
    let not_json = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], "{")));
    assert_eq!(not_json.status, 400);

    let device = answer(w.handle(&request(
        "PATCH",
        "/api/v1/devices/aa:bb:cc:dd:ee:01",
        &[AUTH],
        r#"{"player":"1"}"#,
    )));
    assert_eq!(device.status, 200);
    let device = body(&device);
    assert_eq!(device["applies"], "now");
    assert_eq!(device["device"]["address"], "AA:BB:CC:DD:EE:01");
    assert_eq!(device["device"]["settings"]["player"], "1");
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    assert_eq!(state["players"]["assigned"]["1"], "AA:BB:CC:DD:EE:01");
}

#[test]
fn node_wifi_is_sent_only_to_a_node_on_usb_with_new_firmware() {
    use crate::web::model::Link;
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let url = "/api/v1/nodes/N1/wifi";
    let join = r#"{"ssid": "Home", "password": "secret-pass"}"#;
    let post = |body: &str| answer(w.handle(&request("POST", url, &[AUTH], body)));

    assert_eq!(route("POST", url), Route::SetNodeWifi("N1".into()));
    assert_eq!(route("DELETE", url), Route::ForgetNodeWifi("N1".into()));
    assert_eq!(route("GET", url), Route::WrongMethod);
    assert_eq!(route("POST", "/api/v1/nodes/a.b/wifi"), Route::NotFound);

    let away = post(join);
    assert_eq!(away.status, 409);
    assert_eq!(
        body(&away)["error"],
        "Plug the node into this PC by USB to set up Wi-Fi"
    );

    let (outputs, sent) = std::sync::mpsc::channel();
    shared.node_attached("N1", outputs);
    shared.model().node_found("N1", Link::Usb);
    assert_eq!(post(join).status, 409, "no HELLO yet");
    shared.model().node_hello("N1", [0, 8, 1], 1, 5);
    let old = post(join);
    assert_eq!(old.status, 409);
    assert!(body(&old)["error"].as_str().unwrap().contains("0.8.2"));

    shared.model().node_hello("N1", [0, 8, 2], 1, 5);
    assert_eq!(post("{").status, 400);
    assert_eq!(post(r#"{"ssid": "Home"}"#).status, 400);
    assert_eq!(post(r#"{"ssid": "", "password": ""}"#).status, 400);
    assert_eq!(post(r#"{"ssid": "Home", "password": "short"}"#).status, 400);
    assert!(
        sent.try_recv().is_err(),
        "nothing sent for refused requests"
    );

    let ok = post(join);
    assert_eq!(ok.status, 202);
    assert_eq!(body(&ok), json!({"sent": true}));
    assert!(!String::from_utf8_lossy(&ok.body).contains("secret"));
    let message = sent.try_recv().unwrap();
    assert!(!format!("{message:?}").contains("secret"), "not in Debug");
    let mut payload = vec![4];
    payload.extend_from_slice(b"Home");
    payload.push(11);
    payload.extend_from_slice(b"secret-pass");
    assert_eq!(message.kind(), 0x72);
    assert_eq!(message.encode().unwrap(), payload);
    assert_eq!(
        post(r#"{"ssid": "Cafe", "password": ""}"#).status,
        202,
        "open network"
    );
    let _ = sent.try_recv();

    let forget = answer(w.handle(&request("DELETE", url, &[AUTH], "")));
    assert_eq!(forget.status, 202);
    assert_eq!(sent.try_recv().unwrap().encode().unwrap(), vec![0, 0]);

    shared.model().node_found("N1", Link::Wifi);
    assert_eq!(post(join).status, 409, "only over USB");
    let unauthorised = answer(w.handle(&request("POST", url, &[], join)));
    assert_eq!(unauthorised.status, 401);
}

#[test]
fn the_phone_set_up_password_is_shown_only_when_asked_for() {
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let dir = std::env::temp_dir().join(format!("blueteeth-phone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let keys = Arc::new(crate::tunnel::keys::KeyStore::new(dir.clone()));
    shared.start_computers(Some(keys.clone()));
    shared
        .model()
        .node_found("N1", crate::web::model::Link::Usb);
    let w = Window::new(shared, TOKEN.into(), PORT);
    let url = "/api/v1/nodes/N1/wifi/phone";
    let post = || answer(w.handle(&request("POST", url, &[AUTH], "")));

    // Every role may send a GET (lan.rs), so it isn't one.
    assert_eq!(route("GET", url), Route::WrongMethod);
    assert_eq!(answer(w.handle(&request("POST", url, &[], ""))).status, 401);
    assert_eq!(post().status, 409, "the node hasn't said it");

    let password = WifiPassword::new(b"abcd-efgh-jkmn".to_vec());
    keys.keep_setup_network("N1", "Blueteeth-setup-00N1", &password)
        .unwrap();
    assert_eq!(
        body(&post()),
        json!({"ssid": "Blueteeth-setup-00N1", "password": "abcd-efgh-jkmn"})
    );
    let state = answer(w.handle(&request("GET", "/api/v1/state", &[AUTH], "")));
    assert!(!String::from_utf8_lossy(&state.body).contains("abcd-efgh"));

    keys.forget("N1").unwrap();
    assert_eq!(post().status, 409, "gone with the node");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn node_wifi_scan_is_sent_only_to_a_node_whose_firmware_takes_it() {
    use crate::web::model::Link;
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let url = "/api/v1/nodes/N1/wifi/scan";
    let post = || answer(w.handle(&request("POST", url, &[AUTH], "")));

    assert_eq!(route("POST", url), Route::ScanNodeWifi("N1".into()));
    assert_eq!(route("GET", url), Route::WrongMethod);
    assert_eq!(
        route("POST", "/api/v1/nodes/a.b/wifi/scan"),
        Route::NotFound
    );
    assert_eq!(answer(w.handle(&request("POST", url, &[], ""))).status, 401);

    assert_eq!(post().status, 409, "not connected");
    let (outputs, sent) = std::sync::mpsc::channel();
    shared.node_attached("N1", outputs);
    shared.model().node_found("N1", Link::Usb);
    assert_eq!(post().status, 409, "no HELLO yet");
    shared.model().node_hello("N1", [0, 8, 2], 1, 5);
    let old = post();
    assert_eq!(old.status, 409);
    assert_eq!(
        body(&old)["error"],
        "Update the node to firmware 0.8.3 to scan"
    );
    assert!(sent.try_recv().is_err());

    shared.model().node_hello("N1", [0, 8, 3], 1, 5);
    let ok = post();
    assert_eq!(ok.status, 202);
    assert_eq!(body(&ok), json!({"scanning": true}));
    assert_eq!(sent.try_recv().unwrap(), Message::WifiScan);
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    assert_eq!(state["nodes"][0]["wifi_scan"]["scanning"], true);

    shared.model().node_found("N1", Link::Wifi);
    shared.model().node_hello("N1", [0, 21, 0], 1, 5);
    assert_eq!(
        body(&post())["error"],
        "Update the node to firmware 0.21.1 to scan over Wi-Fi, or plug it in by USB"
    );
    assert!(sent.try_recv().is_err());
    shared.model().node_hello("N1", [0, 21, 1], 1, 5);
    assert_eq!(post().status, 202, "over Wi-Fi too");
    assert_eq!(sent.try_recv().unwrap(), Message::WifiScan);
}

#[test]
fn a_node_on_usb_has_no_home_server() {
    use crate::web::model::Link;
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let home =
        |body: &str| answer(w.handle(&request("POST", "/api/v1/nodes/N1/settings", &[AUTH], body)));
    shared.model().node_found("N1", Link::Usb);
    let usb = home(r#"{"home": "RC0000000000000B"}"#);
    assert_eq!(usb.status, 409);
    assert!(body(&usb)["error"].as_str().unwrap().contains("on USB"));
    // Any server stays possible (it is what USB means).
    assert_eq!(home(r#"{"home": null}"#).status, 200);
    // On Wi-Fi the choice is checked against the cluster instead.
    shared.model().node_found("N1", Link::Wifi);
    let wifi = home(r#"{"home": "RC0000000000000B"}"#);
    assert_eq!(wifi.status, 409);
    assert!(body(&wifi)["error"]
        .as_str()
        .unwrap()
        .contains("isn't in the cluster"));
}

#[test]
fn soloing_switches_every_node_here_and_ending_it_puts_them_back() {
    use crate::web::model::Link;
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let mut sent = Vec::new();
    for node in ["A", "B", "C"] {
        let (outputs, got) = std::sync::mpsc::channel();
        shared.node_attached(node, outputs);
        shared.model().node_found(node, Link::Wifi);
        shared.model().node_hello(node, [0, 9, 2], 1, 5);
        sent.push(got);
    }
    shared.config().set_node_bluetooth("C", false);
    for (node, on) in [("A", true), ("B", true), ("C", false)] {
        assert_eq!(shared.bluetooth_state(node, on), None);
    }
    // What each node is asked, and answers.
    let asked = || {
        let all = ["A", "B", "C"].iter().zip(&sent).map(|(node, got)| {
            let last = got.try_iter().filter_map(|m| match m {
                Message::BluetoothSet { enabled } => Some(enabled),
                _ => None,
            });
            let last = last.last();
            if let Some(on) = last {
                assert_eq!(shared.bluetooth_state(node, on), None);
            }
            last
        });
        all.collect::<Vec<_>>()
    };
    let post = |path: &str, body: &str| {
        let url = format!("/api/v1/nodes/{path}");
        answer(w.handle(&request("POST", &url, &[AUTH], body))).status
    };
    let (on, off) = (Some(true), Some(false));
    assert_eq!(post("X/solo", r#"{"on": true}"#), 404);
    assert_eq!(post("A/solo", "{}"), 400);
    assert_eq!(post("A/solo", r#"{"on": true}"#), 200);
    assert_eq!(asked(), [None, off, None]);
    assert_eq!(post("C/solo", r#"{"on": true}"#), 200);
    assert_eq!(asked(), [off, None, on], "C instead of A");
    assert_eq!(post("C/solo", r#"{"on": false}"#), 200);
    assert_eq!(asked(), [on, on, off], "as before A");
    // Switching one by itself ends it too.
    assert_eq!(post("A/solo", r#"{"on": true}"#), 200);
    assert_eq!(asked(), [None, off, None]);
    assert_eq!(post("C/bluetooth", r#"{"enabled": true}"#), 200);
    assert_eq!(asked(), [None, on, on]);
    assert!(shared.config().solo.is_empty());
}

#[test]
fn node_bluetooth_is_kept_and_sent_when_the_node_can_take_it() {
    use crate::web::model::Link;
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let url = "/api/v1/nodes/N1/bluetooth";
    let post = |body: &str| answer(w.handle(&request("POST", url, &[AUTH], body)));

    assert_eq!(route("POST", url), Route::SetNodeBluetooth("N1".into()));
    assert_eq!(route("GET", url), Route::WrongMethod);
    assert_eq!(
        route("POST", "/api/v1/nodes/a.b/bluetooth"),
        Route::NotFound
    );
    let unauthorised = answer(w.handle(&request("POST", url, &[], r#"{"enabled":false}"#)));
    assert_eq!(unauthorised.status, 401);
    let foreign = answer(w.handle(&request(
        "POST",
        url,
        &[AUTH, ("Origin", "http://evil.example")],
        r#"{"enabled":false}"#,
    )));
    assert_eq!(foreign.status, 403);
    assert_eq!(post("{").status, 400);
    assert_eq!(post(r#"{"enabled": "no"}"#).status, 400);
    assert!(shared.config().node_bluetooth("N1"), "nothing kept");

    // Not connected: kept for later.
    let away = post(r#"{"enabled": false}"#);
    assert_eq!(away.status, 200);
    assert_eq!(
        body(&away),
        json!({"bluetooth": {"enabled": null, "wanted": false, "supported": null},
               "applies": "conn"})
    );
    assert!(!shared.config().node_bluetooth("N1"));

    // It connects and says it's on: the service turns it off, once.
    let (outputs, sent) = std::sync::mpsc::channel();
    shared.node_attached("N1", outputs);
    shared.model().node_found("N1", Link::Wifi);
    shared.model().node_hello("N1", [0, 9, 2], 1, 5);
    assert_eq!(
        shared.bluetooth_state("N1", true),
        Some(Message::BluetoothSet { enabled: false })
    );
    assert_eq!(shared.bluetooth_state("N1", true), None);
    assert_eq!(shared.bluetooth_state("N1", false), None);

    // Connected: sent at once, over Wi-Fi too.
    let on = post(r#"{"enabled": true}"#);
    assert_eq!(on.status, 200);
    assert_eq!(body(&on)["applies"], "now");
    assert_eq!(
        body(&on)["bluetooth"],
        json!({"enabled": false, "wanted": true, "supported": true})
    );
    assert_eq!(
        sent.try_recv().unwrap(),
        Message::BluetoothSet { enabled: true }
    );
    assert_eq!(shared.bluetooth_state("N1", true), None);
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    assert_eq!(
        state["nodes"][0]["bluetooth"],
        json!({"enabled": true, "wanted": true, "supported": true})
    );

    // Older firmware: never sent; turning off is refused.
    shared.model().node_hello("N1", [0, 9, 1], 1, 5);
    let old = post(r#"{"enabled": false}"#);
    assert_eq!(old.status, 409);
    assert!(body(&old)["error"].as_str().unwrap().contains("0.9.2"));
    assert_eq!(post(r#"{"enabled": true}"#).status, 200);
    assert!(sent.try_recv().is_err(), "nothing sent to an old node");
}

#[test]
fn node_update_starts_once_for_a_node_that_can_take_it() {
    use crate::firmware::test_images::{image, uf2};
    use crate::web::model::{Link, UpdatePhase};
    let dir = std::env::temp_dir().join(format!("blueteeth-ota-http-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("blueteeth_m4.uf2");
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let url = "/api/v1/nodes/N1/update";
    let post = || answer(w.handle(&request("POST", url, &[AUTH], "")));
    let state = || {
        // As it is now: what the test changes doesn't come by the window.
        shared.state_changed();
        body(&answer(w.handle(&request(
            "GET",
            "/api/v1/state",
            &[AUTH],
            "",
        ))))
    };
    let path = file.to_string_lossy().into_owned();
    let patch = json!({"advanced": {"firmware_file": path}});
    shared.config().patch_settings(&patch).unwrap();

    assert_eq!(route("GET", url), Route::WrongMethod);
    assert_eq!(route("POST", "/api/v1/nodes/a.b/update"), Route::NotFound);
    assert_eq!(answer(w.handle(&request("POST", url, &[], ""))).status, 401);
    let missing = post();
    assert_eq!(missing.status, 409);
    assert!(body(&missing)["error"]
        .as_str()
        .unwrap()
        .starts_with("No node firmware to install"));
    assert_eq!(state()["firmware_available"], Value::Null);
    assert_eq!(state()["features"]["ota"], true);

    std::fs::write(&file, uf2(&image("blueteeth_m4", Some("0.9.1"), 3000))).unwrap();
    assert_eq!(state()["firmware_available"], "0.9.1");
    assert_eq!(post().status, 409, "not connected");
    let (outputs, _sent) = std::sync::mpsc::channel();
    shared.node_attached("N1", outputs);
    shared.model().node_found("N1", Link::Wifi);
    assert_eq!(post().status, 409, "no HELLO yet");
    shared.model().node_hello("N1", [0, 8, 8], 1, 5);
    let old = post();
    assert_eq!(old.status, 409);
    assert!(body(&old)["error"].as_str().unwrap().contains("0.8.8"));
    assert_eq!(state()["nodes"][0]["update"]["state"], "idle");

    shared.model().node_hello("N1", [0, 9, 0], 1, 5);
    let ok = post();
    assert_eq!(ok.status, 202, "over Wi-Fi too");
    assert_eq!(body(&ok), json!({"updating": true, "version": "0.9.1"}));
    let image = shared.take_update_request("N1").unwrap();
    assert_eq!(image.version, [0, 9, 1]);
    assert!(shared.take_update_request("N1").is_none());
    let update = &state()["nodes"][0]["update"];
    assert_eq!(update["state"], "sending");
    assert_eq!(update["percent"], 0);
    assert_eq!(post().status, 409, "already running");

    shared.model().update_failed("N1", "test");
    assert_eq!(post().status, 202, "again after a failure");
    shared
        .model()
        .update_phase("N1", UpdatePhase::Restarting(Instant::now()));
    assert_eq!(post().status, 409, "still restarting");
    shared.node_detached("N1");
    assert!(shared.take_update_request("N1").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pairing_bond_sync_forget_and_node_settings_end_to_end() {
    use crate::tunnel::message::{kind as msg, BondRecord, NodeSetting, ScanResult, Transport};
    use crate::web::model::Link;
    use std::sync::mpsc::{channel, Receiver};

    let dir = std::env::temp_dir().join(format!("blueteeth-pair-http-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    shared.load_bonds(Some(dir.join("bonds.bin")));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let call = |method: &str, url: &str, body: &str| {
        let a = answer(w.handle(&request(method, url, &[AUTH], body)));
        (a.status, body_or_null(&a))
    };
    fn body_or_null(a: &Answer) -> Value {
        serde_json::from_slice(&a.body).unwrap_or(Value::Null)
    }
    let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
    let connect = |serial: &str, firmware: [u8; 3]| {
        let (tx, rx) = channel();
        shared.node_attached(serial, tx);
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, firmware, 1, 5);
        shared.radio_hello(serial, firmware);
        rx
    };
    const PAD: [u8; 6] = [0x98, 0xB6, 0xE9, 0x01, 0x02, 0x7C];
    let mut key_bytes = vec![1, 0];
    key_bytes.extend_from_slice(&PAD);
    key_bytes.push(4);
    key_bytes.extend_from_slice(&[0xA7; 16]);
    let record = BondRecord::new(key_bytes.clone()).unwrap();

    // An old node is skipped; two new ones sync (nothing to sync yet).
    let old = connect("OLD", [0, 9, 5]);
    assert!(drain(&old).is_empty());
    let a = connect("A", [0, 10, 0]);
    let b = connect("B", [0, 10, 0]);
    assert_eq!(drain(&a), vec![Message::BondsGet]);
    assert_eq!(drain(&b), vec![Message::BondsGet]);
    for node in ["A", "B"] {
        assert!(shared
            .radio_message(node, Message::BondsEnd { count: 0 })
            .is_none());
    }

    // Another computer linked in as a node (a cluster's server): never
    // looked on, and not said to need firmware.
    let (pc_tx, pc_rx) = channel();
    shared.node_attached("RC0000000000ABF7", pc_tx);
    shared
        .model()
        .node_found("RC0000000000ABF7", Link::Computer);

    // Scan on all nodes: the old one is skipped.
    let (status, scan) = call("POST", "/api/v1/scan", "");
    assert_eq!(status, 202, "{scan}");
    assert_eq!(scan["nodes"], json!(["A", "B"]));
    assert_eq!(
        scan["skipped"],
        json!([{ "node": "OLD", "why": scan["skipped"][0]["why"] }])
    );
    assert!(pc_rx.try_recv().is_err());
    assert_eq!(drain(&a), vec![Message::ScanStart { seconds: 20 }]);
    assert_eq!(call("POST", "/api/v1/scan", r#"{"nodes": []}"#).0, 400);
    assert_eq!(call("POST", "/api/v1/scan", r#"{"nodes": ["OLD"]}"#).0, 409);
    drain(&b);
    let heard = |rssi: i8| {
        Message::ScanResult(ScanResult {
            transport: Transport::Classic,
            address_type: 0,
            address: PAD,
            rssi,
            class_of_device: 0x00_2508,
            appearance: 0,
            flags: 2,
            name: "Joy-Con (R)".into(),
        })
    };
    shared.radio_message("A", heard(-70));
    shared.radio_message("B", heard(-55));
    let state = w.state_json();
    assert_eq!(state["features"]["pairing"], true);
    let result = &state["pairing"]["scan"]["results"][0];
    assert_eq!(result["best"], "B");
    assert_eq!(result["name"], "Joy-Con (R)");

    // Pair: B hears it best.
    assert_eq!(
        call("POST", "/api/v1/pair", r#"{"address": "nope"}"#).0,
        400
    );
    let (status, pair) = call(
        "POST",
        "/api/v1/pair",
        r#"{"address": "98:b6:e9:01:02:7c"}"#,
    );
    assert_eq!((status, &pair["node"]), (202, &json!("B")));
    assert_eq!(
        drain(&b),
        vec![Message::Pair {
            transport: Transport::Classic,
            address_type: 0,
            address: PAD,
            audio: false,
        }]
    );
    assert_eq!(
        drain(&a),
        vec![Message::ScanStop],
        "the other node stops looking"
    );
    shared.radio_message(
        "B",
        Message::PairPrompt {
            address: PAD,
            kind: 2,
            passkey: 42,
        },
    );
    assert_eq!(w.state_json()["pairing"]["pair"]["prompt"]["passkey"], 42);
    assert_eq!(
        call("POST", "/api/v1/pair/input", r#"{"answer": "accept"}"#).0,
        202
    );
    assert_eq!(
        drain(&b),
        vec![Message::PairInput {
            address: PAD,
            kind: 1,
            passkey: 0
        }]
    );
    shared.radio_message(
        "B",
        Message::PairResult {
            address: PAD,
            status: 0,
        },
    );
    shared.radio_message("B", Message::BondRecord(record.clone()));
    assert_eq!(
        drain(&a),
        vec![Message::BondPush(record.clone())],
        "copied to A"
    );
    shared.radio_message(
        "A",
        Message::BondPushed {
            address: PAD,
            status: 0,
        },
    );
    let state = w.state_json();
    assert_eq!(state["pairing"]["pair"]["result"], "paired");
    assert_eq!(state["pairing"]["pair"]["copied_to"], 1);
    let device = &state["devices"][0];
    assert_eq!(device["address"], "98:B6:E9:01:02:7C");
    assert_eq!(device["name"], "Joy-Con (R)", "known from its bond");
    assert_eq!(device["paired"], json!({"on": 2, "of": 2}));
    // No key material anywhere the window sees, nor in the log.
    let text = state.to_string();
    assert!(
        !text.contains("a7a7") && !text.contains("A7A7") && !text.contains("167,167"),
        "{text}"
    );
    assert!(shared
        .logs
        .after(0)
        .iter()
        .all(|l| !l.text.contains("a7a7")));
    assert_eq!(call("DELETE", "/api/v1/pair", "").0, 200);
    assert_eq!(w.state_json()["pairing"]["pair"], Value::Null);

    // The master copy is on disk, and a restart reads it back.
    let reread = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
    reread.load_bonds(Some(dir.join("bonds.bin")));
    assert_eq!(reread.bonds().entry(&PAD).unwrap().record, record);

    // Forget: A is told now; B is offline and told when it's back, and
    // its listing doesn't bring the bond back.
    shared.node_detached("B");
    let (status, forgot) = call("POST", "/api/v1/devices/98:B6:E9:01:02:7C/forget", "");
    assert_eq!(status, 200);
    assert_eq!(
        forgot,
        json!({"forgotten": true, "nodes_now": 1, "nodes_later": 1})
    );
    assert_eq!(drain(&a), vec![Message::BondDelete { address: PAD }]);
    assert_eq!(w.state_json()["devices"], json!([]), "hidden");
    let b = connect("B", [0, 10, 0]);
    assert_eq!(
        drain(&b),
        vec![Message::BondDelete { address: PAD }, Message::BondsGet]
    );
    shared.radio_message("B", Message::BondRecord(record));
    assert_eq!(drain(&b), vec![Message::BondDelete { address: PAD }]);
    shared.radio_message("B", Message::BondsEnd { count: 1 });
    shared.radio_message(
        "A",
        Message::BondDeleted {
            address: PAD,
            status: 0,
        },
    );
    shared.radio_message(
        "B",
        Message::BondDeleted {
            address: PAD,
            status: 0,
        },
    );
    assert!(!shared.bonds().forgetting(&PAD));
    assert!(shared.bonds().entry(&PAD).is_none());

    // Node settings: only once the node has listed them.
    let url = "/api/v1/nodes/A/settings";
    let (status, refusal) = call("POST", url, r#"{"max_devices": 3}"#);
    assert_eq!(status, 409);
    assert_eq!(refusal["error"], crate::web::pairing::NEEDS_FIRMWARE);
    // A refused change saves none of its parts.
    let (status, _) = call(
        "POST",
        url,
        r#"{"max_devices": 3, "name": "Hall", "signal_offset_db": 5}"#,
    );
    assert_eq!(status, 409);
    assert_eq!(shared.config().node_name("A"), None);
    assert!(!shared.config().nodes.contains_key("A"));
    // A node this service has never seen: nothing is made for it.
    let (status, _) = call(
        "POST",
        "/api/v1/nodes/NEVERSEEN1/settings",
        r#"{"name": "Attic", "signal_offset_db": 3}"#,
    );
    assert_eq!(status, 404);
    assert!(!shared.config().nodes.contains_key("NEVERSEEN1"));
    shared.radio_message(
        "A",
        Message::NodeSettings(vec![
            NodeSetting::byte(setting::MAX_DEVICES, 4),
            NodeSetting::byte(setting::STATUS_LIGHT, 1),
        ]),
    );
    let node = w.state_json()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["serial"] == "A")
        .cloned()
        .unwrap();
    assert_eq!(node["settings"]["max_devices"], 4);
    assert_eq!(node["max_devices"], 4);
    assert_eq!(node["settings"]["tx_power_dbm"], Value::Null);
    assert_eq!(call("POST", url, r#"{"max_devices": 9}"#).0, 400);
    assert_eq!(
        call("POST", url, r#"{"tx_power_dbm": 4}"#).0,
        409,
        "not listed"
    );
    assert_eq!(call("POST", url, r#"{"colour": 4}"#).0, 400);
    assert_eq!(call("POST", url, "{}").0, 400);
    // A fitted light: refused if the board uses the pin, else to the node
    // only if it lists the key.
    let (status, why) = call(
        "POST",
        url,
        r#"{"light_fitted": {"kind": "pin", "pins": [25]}}"#,
    );
    assert_eq!(status, 400);
    assert!(why.to_string().contains("board"), "{why}");
    assert_eq!(call("POST", url, r#"{"light_level": 101}"#).0, 400);
    for seconds in ["4", "3601", "-1", "\"x\""] {
        let body = format!("{{\"rest_after_s\": {seconds}}}");
        assert_eq!(call("POST", url, &body).0, 400, "{seconds}");
    }
    assert_eq!(
        call(
            "POST",
            url,
            r#"{"light_fitted": {"kind": "ws2812", "pins": [16]}}"#
        )
        .0,
        409,
        "not listed"
    );
    let (status, changed) = call(
        "POST",
        url,
        r#"{"max_devices": 3, "status_light": false, "name": "Kitchen", "signal_offset_db": -4}"#,
    );
    assert_eq!((status, &changed["applies"]), (200, &json!("now")));
    assert_eq!(
        drain(&a),
        vec![Message::NodeSettings(vec![
            NodeSetting::byte(setting::MAX_DEVICES, 3),
            NodeSetting::byte(setting::STATUS_LIGHT, 0),
        ])]
    );
    assert_eq!(shared.config().node_name("A").as_deref(), Some("Kitchen"));
    assert_eq!(shared.config().nodes["A"].signal_offset_db, -4);
    assert_eq!(call("POST", url, r#"{"name": null}"#).0, 200);
    assert_eq!(shared.config().node_name("A"), None);
    assert_eq!(call("POST", "/api/v1/nodes/A/identify", "").0, 202);
    assert_eq!(
        drain(&a),
        vec![Message::NodeSettings(vec![NodeSetting::byte(
            setting::IDENTIFY,
            10
        )])]
    );
    assert_eq!(call("POST", "/api/v1/nodes/A/restart", "").0, 202);
    assert_eq!(drain(&a)[0].encode().unwrap(), vec![0x81, 0]);
    assert_eq!(call("POST", "/api/v1/nodes/OLD/restart", "").0, 409);
    shared.radio_refused("A", msg::NODE_SETTINGS);
    assert_eq!(call("POST", "/api/v1/nodes/A/identify", "").0, 409);
    let unauthorised = answer(w.handle(&request("POST", "/api/v1/scan", &[], "")));
    assert_eq!(unauthorised.status, 401);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn room_names_and_status_pages_reach_the_nodes() {
    use crate::tunnel::message::{kind as msg, setting, NodeSetting};
    use crate::web::model::Link;
    use std::sync::mpsc::{channel, Receiver};

    let mut config = Config::default();
    config.set_node_name("NEW", Some("Living room"));
    let shared = Arc::new(Shared::new(config, None, Arc::new(LogRing::default())));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let call =
        |url: &str, body: &str| answer(w.handle(&request("POST", url, &[AUTH], body))).status;
    let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
    let connect = |serial: &str, firmware: [u8; 3]| {
        let (tx, rx) = channel();
        shared.node_attached(serial, tx);
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, firmware, 1, 5);
        shared.radio_hello(serial, firmware);
        rx
    };
    let page = |on: u8, name: &str| {
        Message::NodeSettings(vec![
            NodeSetting::byte(setting::MAX_DEVICES, 8),
            NodeSetting::byte(setting::STATUS_PAGE, on),
            NodeSetting::room_name(name),
        ])
    };
    let settings_of = |serial: &str| {
        w.state_json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["serial"] == serial)
            .unwrap()["settings"]
            .clone()
    };

    // A 0.11.15 node connects with no name: it gets its room once it
    // lists its settings (after SYNC), and not again once it has it.
    let new = connect("NEW", [0, 11, 15]);
    drain(&new);
    assert!(shared.radio_message("NEW", page(1, "")).is_none());
    assert_eq!(
        drain(&new),
        vec![Message::NodeSettings(vec![NodeSetting::room_name(
            "Living room"
        )])]
    );
    assert!(shared
        .radio_message("NEW", page(1, "Living room"))
        .is_none());
    assert!(drain(&new).is_empty());
    assert_eq!(settings_of("NEW")["status_page"], true);

    // Renamed: the new name goes now, cut to 32 bytes.
    let long = "Upstairs landing by the big window";
    assert_eq!(
        call(
            "/api/v1/nodes/NEW/settings",
            &format!(r#"{{"name": "{long}"}}"#)
        ),
        200
    );
    let sent = drain(&new);
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].encode().unwrap()[2..],
        long.as_bytes()[..32].trim_ascii_end().to_vec()[..]
    );
    // Back to no name: the node is sent an empty one.
    shared.radio_message("NEW", page(1, &long[..32]));
    drain(&new);
    assert_eq!(call("/api/v1/nodes/NEW/settings", r#"{"name": null}"#), 200);
    assert_eq!(
        drain(&new),
        vec![Message::NodeSettings(vec![NodeSetting::room_name("")])]
    );

    // The status page switch applies now.
    assert_eq!(
        call("/api/v1/nodes/NEW/settings", r#"{"status_page": false}"#),
        200
    );
    assert_eq!(
        drain(&new),
        vec![Message::NodeSettings(vec![NodeSetting::byte(
            setting::STATUS_PAGE,
            0
        )])]
    );
    shared.radio_message("NEW", page(0, ""));
    assert_eq!(settings_of("NEW")["status_page"], false);

    // A node before 0.11.15 lists neither key: renaming it sends
    // nothing and fails nothing; the switch is refused, not sent.
    let old = connect("OLD", [0, 11, 14]);
    shared.radio_message(
        "OLD",
        Message::NodeSettings(vec![NodeSetting::byte(setting::MAX_DEVICES, 8)]),
    );
    drain(&old);
    assert_eq!(
        call("/api/v1/nodes/OLD/settings", r#"{"name": "Garage"}"#),
        200
    );
    assert_eq!(shared.config().node_name("OLD").as_deref(), Some("Garage"));
    assert!(drain(&old).is_empty());
    assert_eq!(
        call("/api/v1/nodes/OLD/settings", r#"{"status_page": true}"#),
        409
    );
    assert!(drain(&old).is_empty());
    assert_eq!(settings_of("OLD")["status_page"], Value::Null);
    // One that refuses NODE_SETTINGS altogether isn't sent its name.
    shared.radio_refused("OLD", msg::NODE_SETTINGS);
    assert_eq!(
        call("/api/v1/nodes/OLD/settings", r#"{"name": "Shed"}"#),
        200
    );
    assert!(drain(&old).is_empty());
}

#[test]
fn moving_by_kind_and_quiet_lights_reach_only_nodes_that_take_them() {
    use crate::tunnel::message::{setting, HandoffOverride, NodeSetting};
    use crate::web::model::Link;
    use std::sync::mpsc::{channel, Receiver};

    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let call = |method: &str, url: &str, body: &str| {
        answer(w.handle(&request(method, url, &[AUTH], body))).status
    };
    let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
    let connect = |serial: &str, firmware: [u8; 3]| {
        let (tx, rx) = channel();
        shared.node_attached(serial, tx);
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, firmware, 1, 5);
        shared.radio_hello(serial, firmware);
        rx
    };
    // Everything at the service's values, so only the overrides go.
    let listed = |kinds: bool| {
        let mut list = vec![
            NodeSetting::byte(setting::MAX_DEVICES, 8),
            NodeSetting::byte(setting::STATUS_LIGHT, 1),
        ];
        list.extend(crate::web::rooms::wanted_settings(
            &shared.config().settings.roaming,
        ));
        if !kinds {
            list.retain(|s| s.key != setting::HANDOFF_KINDS);
        }
        Message::NodeSettings(list)
    };
    let pad = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];

    let new = connect("NEW", [0, 11, 18]);
    let old = connect("OLD", [0, 11, 17]);
    assert!(shared.radio_message("NEW", listed(true)).is_none());
    assert!(shared.radio_message("OLD", listed(false)).is_none());
    assert_eq!(
        drain(&new).last(),
        Some(&Message::HandoffOverrides(Vec::new())),
        "a 0.11.18 node gets the (empty) list once"
    );
    assert!(
        !drain(&old)
            .iter()
            .any(|m| matches!(m, Message::HandoffOverrides(_))),
        "an older node never does"
    );

    // A device's own choice goes to the nodes that take it, at once.
    let url = "/api/v1/devices/3C:FA:06:00:00:C2";
    assert_eq!(call("PATCH", url, r#"{"handoff": "sometimes"}"#), 400);
    assert_eq!(call("PATCH", url, r#"{"handoff": "never"}"#), 200);
    assert_eq!(
        drain(&new),
        vec![Message::HandoffOverrides(vec![HandoffOverride {
            address: pad,
            choice: 2
        }])]
    );
    assert!(drain(&old).is_empty());
    assert_eq!(call("PATCH", url, r#"{"name": "Desk pad"}"#), 200);
    assert!(drain(&new).is_empty(), "nothing else sends it again");

    // The device's page: whether it moves, and the older nodes.
    let mut roaming = shared.config().settings.roaming.clone();
    roaming.handoff = true;
    shared.config().settings.roaming = roaming;
    let mut fake = json!({"devices": [
        {"address": "3C:FA:06:00:00:C2", "kind": "controller", "settings": {"handoff": "never"}},
        {"address": "28:CD:C1:00:00:A1", "kind": "keyboard", "settings": {"handoff": "default"}},
        {"address": "28:CD:C1:00:00:A2", "kind": "unknown", "settings": {"handoff": "always"}},
    ]});
    shared.decorate_rooms(&mut fake, &shared.config());
    let moving = |i: usize| fake["devices"][i]["moving"].clone();
    assert_eq!(moving(0)["moves"], false, "its own choice is Never");
    assert_eq!(moving(1)["moves"], true, "keyboards move by default");
    assert_eq!(
        moving(2)["moves"],
        false,
        "a kind not known yet never moves"
    );
    assert_eq!(moving(0)["older_nodes"], json!(["Node OLD"]));

    // The status light: Quiet only for nodes that have it.
    assert_eq!(
        call(
            "POST",
            "/api/v1/nodes/OLD/settings",
            r#"{"status_light": "quiet"}"#
        ),
        409
    );
    assert!(drain(&old).is_empty());
    assert_eq!(
        call(
            "POST",
            "/api/v1/nodes/NEW/settings",
            r#"{"status_light": "dim"}"#
        ),
        400
    );
    assert_eq!(
        call(
            "POST",
            "/api/v1/nodes/NEW/settings",
            r#"{"status_light": "quiet"}"#
        ),
        200
    );
    assert_eq!(
        drain(&new),
        vec![Message::NodeSettings(vec![NodeSetting::byte(
            setting::STATUS_LIGHT,
            2
        )])]
    );
    assert_eq!(
        call(
            "POST",
            "/api/v1/nodes/OLD/settings",
            r#"{"status_light": "off"}"#
        ),
        200
    );
    let nodes = w.state_json()["nodes"].clone();
    let node = |serial: &str| {
        nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["serial"] == serial)
            .unwrap()["settings"]
            .clone()
    };
    assert_eq!(node("NEW")["quiet_light"], true);
    assert_eq!(node("OLD")["quiet_light"], false);
    assert_eq!(node("OLD")["status_light"], "on");
}

#[test]
fn weak_devices_are_handed_off_only_while_another_node_could_take_them() {
    use crate::tunnel::message::{setting, NodeSetting};
    use crate::web::model::Link;
    use std::sync::mpsc::{channel, Receiver};

    let mut config = Config::default();
    config.settings.roaming.handoff = true;
    let shared = Arc::new(Shared::new(config, None, Arc::new(LogRing::default())));
    let connect = |serial: &str| {
        let (tx, rx) = channel();
        shared.node_attached(serial, tx);
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, [0, 11, 18], 1, 8);
        shared.radio_hello(serial, [0, 11, 18]);
        rx
    };
    // The hand-off level last sent, if any was.
    let sent = |rx: &Receiver<Message>| -> Option<NodeSetting> {
        rx.try_iter()
            .filter_map(|m| match m {
                Message::NodeSettings(list) => {
                    list.into_iter().find(|s| s.key == setting::HANDOFF_BELOW)
                }
                _ => None,
            })
            .last()
    };
    let level = |value| NodeSetting::byte(setting::HANDOFF_BELOW, value);
    let says = |serial: &str, value| {
        assert!(shared
            .radio_message(serial, Message::NodeSettings(vec![level(value)]))
            .is_none());
    };

    let a = connect("A");
    says("A", 0xB0);
    assert_eq!(sent(&a), Some(level(0)), "the only node keeps weak devices");
    says("A", 0);
    assert_eq!(sent(&a), None);

    let _b = connect("B");
    assert_eq!(sent(&a), Some(level(0xB0)), "B could take them");
    says("A", 0xB0);

    let _ = shared.bluetooth_state("B", false);
    assert_eq!(sent(&a), Some(level(0)), "not with its Bluetooth off");
    says("A", 0);
    let _ = shared.bluetooth_state("B", true);
    assert_eq!(sent(&a), Some(level(0xB0)));
    says("A", 0xB0);

    shared.radio_gone("B");
    assert_eq!(sent(&a), Some(level(0)), "nor once it's gone");
}

#[test]
fn a_switch2_controller_never_paired_here_is_not_taken() {
    use crate::web::model::Link;
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let (tx, rx) = std::sync::mpsc::channel();
    shared.node_attached("A", tx);
    shared.model().node_found("A", Link::Usb);
    shared.model().node_hello("A", [0, 11, 37], 1, 8);
    shared.radio_hello("A", [0, 11, 37]);
    const PAD: [u8; 6] = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];
    let text = "3C:FA:06:00:00:C2";
    let seen = |kind| Message::AdvSeen {
        address_type: 0,
        address: PAD,
        rssi: -50,
        kind,
        flags: 0,
    };
    let heard = || {
        let readings = shared
            .model()
            .signal
            .json(text, Instant::now(), SystemTime::now());
        readings.to_string().contains("-50")
    };
    assert!(!shared.switch2_known(&PAD));
    shared.radio_message("A", seen(2));
    assert!(!heard(), "its advert isn't even counted");
    // Once paired (so named), it's taken.
    shared.model().remember_name(text, "Joy-Con 2 (R)");
    assert!(shared.switch2_known(&PAD));
    shared.radio_message("A", seen(2));
    assert!(heard());
    // Forgotten: kept out, though its settings are kept, until it's paired.
    shared.forget_device(PAD, false);
    assert!(shared.config().forgotten.contains_key(text));
    assert!(!shared.switch2_known(&PAD), "forgotten");
    shared.config().restore_device(text);
    assert!(shared.switch2_known(&PAD), "paired again");
    drop(rx);
    // With no other node, it can't move anywhere.
    let mut state = json!({"devices": [{"address": text, "node": "A"}]});
    shared.decorate_rooms(&mut state, &shared.config());
    assert_eq!(state["devices"][0]["moving"]["nowhere"], true);
}

#[test]
fn rooms_are_chosen_and_their_settings_pushed() {
    use crate::tunnel::message::{setting, NodeSetting};
    use crate::web::model::Link;
    use std::sync::mpsc::{channel, Receiver};

    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
    let connect = |serial: &str, firmware: [u8; 3]| {
        let (tx, rx) = channel();
        shared.node_attached(serial, tx);
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, firmware, 1, 8);
        shared.radio_hello(serial, firmware);
        rx
    };
    const PAD: [u8; 6] = [0x3C, 0xFA, 0x06, 0x00, 0x00, 0xC2];
    let seen = |rssi| Message::AdvSeen {
        address_type: 0,
        address: PAD,
        rssi,
        kind: 1,
        flags: 1,
    };

    // Mode 1 for 0.11 nodes only, at HELLO.
    let a = connect("A", [0, 11, 0]);
    let b = connect("B", [0, 11, 0]);
    let old = connect("C", [0, 10, 1]);
    assert!(drain(&a).contains(&Message::Arbitration { mode: 1 }));
    assert!(drain(&b).contains(&Message::Arbitration { mode: 1 }));
    assert!(!drain(&old)
        .iter()
        .any(|m| matches!(m, Message::Arbitration { .. })));

    // The room keys a node lists are brought in line, once.
    let listed = vec![
        NodeSetting::byte(setting::MAX_DEVICES, 8),
        NodeSetting::byte(setting::WEAK_LINK_BELOW, 0),
        NodeSetting::byte(setting::REFUSE_FOR, 10),
        NodeSetting::byte(setting::HANDOFF_BELOW, 0),
        NodeSetting::byte(setting::HANDOFF_AFTER, 3),
        NodeSetting::byte(setting::HANDOFF_COOLDOWN, 30),
    ];
    shared.radio_message("A", Message::NodeSettings(listed.clone()));
    assert_eq!(
        drain(&a),
        vec![Message::NodeSettings(vec![NodeSetting::byte(
            setting::WEAK_LINK_BELOW,
            0xAB
        )])],
        "-85 dBm"
    );
    shared.radio_message("A", Message::NodeSettings(listed.clone()));
    assert!(drain(&a).is_empty(), "not sent again in a loop");
    shared.radio_message("C", Message::NodeSettings(listed));

    // A change goes to every 0.11 node at once; turning choosing off
    // sends mode 0.
    let patched = answer(w.handle(&request(
        "PATCH",
        "/api/v1/settings",
        &[AUTH],
        r#"{"roaming":{"handoff":true,"by_signal":false}}"#,
    )));
    assert_eq!(patched.status, 200);
    let sent = drain(&a);
    assert!(sent.contains(&Message::Arbitration { mode: 0 }), "{sent:?}");
    assert!(sent.iter().any(|m| matches!(m, Message::NodeSettings(list)
        if list.contains(&NodeSetting::byte(setting::HANDOFF_BELOW, 0xB0)))));
    assert!(drain(&b).contains(&Message::Arbitration { mode: 0 }));
    assert!(drain(&old).is_empty(), "older nodes get nothing new");
    answer(w.handle(&request(
        "PATCH",
        "/api/v1/settings",
        &[AUTH],
        r#"{"roaming":{"by_signal":true}}"#,
    )));
    drain(&a);
    drain(&b);

    // Both hear the pad; B by more than the margin: B connects it.
    // It is decided as soon as both have reported, not at the end of the
    // window.
    assert!(shared.radio_message("B", seen(-60)).is_none());
    shared.radio_message("B", seen(-56));
    let now = Instant::now();
    shared.rooms_tick(now);
    assert!(drain(&b).is_empty(), "A hasn't reported yet");
    shared.radio_message("A", seen(-71));
    shared.rooms_tick(now);
    let connect_msg = Message::Connect {
        address_type: 0,
        address: PAD,
    };
    assert_eq!(drain(&b), vec![connect_msg.clone()]);
    assert!(drain(&a).is_empty());
    // B can't: A, still hearing it, is tried at once.
    shared.radio_message("A", seen(-70));
    shared.radio_message(
        "B",
        Message::ConnectFailed {
            address_type: 0,
            address: PAD,
            status: 2,
        },
    );
    assert_eq!(drain(&a), vec![connect_msg]);

    // The device's detail shows the choice and what happened.
    let mut fake = serde_json::json!({"devices": [{"address": "3C:FA:06:00:00:C2"}]});
    shared.decorate_rooms(&mut fake, &shared.config());
    let d = &fake["devices"][0];
    assert_eq!(d["room"]["node"], "A");
    assert_eq!(
        d["room"]["readings"][1]["dbm"], -58,
        "B: mean of -60 and -56"
    );
    assert_eq!(d["room_events"][0]["kind"], "connect_failed");
    // Its advertising went into the Signal page's history.
    assert!(shared
        .model()
        .signal
        .latest("3C:FA:06:00:00:C2", "A", Instant::now())
        .is_some());
}

#[test]
fn the_shared_identity_is_copied_and_never_shown() {
    use crate::tunnel::message::{NodeIdentity, SharedIdentity};
    use crate::web::model::Link;
    use std::sync::mpsc::{channel, Receiver};

    let dir = std::env::temp_dir().join(format!("blueteeth-identity-http-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    shared.load_identity(Some(dir.join("identity.bin")));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let call = |method: &str, url: &str| {
        let a = answer(w.handle(&request(method, url, &[AUTH], "")));
        (
            a.status,
            serde_json::from_slice::<Value>(&a.body).unwrap_or(Value::Null),
        )
    };
    let drain = |rx: &Receiver<Message>| -> Vec<Message> { rx.try_iter().collect() };
    let connect = |serial: &str| {
        let (tx, rx) = channel();
        shared.node_attached(serial, tx);
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, [0, 10, 1], 1, 8);
        rx
    };
    let node = |serial: &str| {
        w.state_json()["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["serial"] == serial)
            .cloned()
            .unwrap()
    };
    const A1: [u8; 6] = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1];
    const A9: [u8; 6] = [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA9];
    const C1: [u8; 6] = [0x28, 0xCD, 0xC1, 0x1A, 0x00, 0xC1];
    let mut bytes = [0xA7; 38];
    bytes[..6].copy_from_slice(&A1);
    let identity = SharedIdentity::from_bytes(bytes);
    let report = |active, factory, flags, bonds| {
        Message::Identity(NodeIdentity {
            active,
            factory,
            flags,
            bonds,
        })
    };

    // A (factory address, bonds) and B (A's imported): A1 is taken.
    let a = connect("A");
    let b = connect("B");
    assert_eq!(node("A")["identity"], Value::Null, "nothing reported yet");
    assert!(shared.radio_message("A", report(A1, A1, 2, 4)).is_none());
    assert_eq!(drain(&a), vec![Message::IdentityGet]);
    shared.radio_message("B", report(A1, A9, 3, 4));
    assert!(drain(&b).is_empty());
    shared.radio_message("A", Message::IdentityRecord(Some(identity.clone())));
    let state = w.state_json();
    assert_eq!(state["shared_identity"], "28:CD:C1:00:00:A1");
    assert_eq!(state["features"]["identity"], true);
    assert_eq!(node("B")["identity"]["shared"], true);
    assert!(dir.join("identity.bin").exists());

    // A new node with no pairings gets it by itself.
    let n = connect("N");
    shared.radio_message("N", report(C1, C1, 2, 0));
    assert_eq!(drain(&n), vec![Message::IdentityPush(identity.clone())]);
    shared.radio_message("N", Message::IdentityPushed { status: 0 });
    shared.radio_message("N", report(A1, C1, 3, 0));
    assert_eq!(node("N")["identity"]["shared"], true);

    // One with pairings of its own waits for the owner.
    let p = connect("P");
    shared.radio_message("P", report(C1, C1, 2, 3));
    assert!(drain(&p).is_empty());
    let shown = node("P")["identity"].clone();
    assert_eq!(shown["shared"], false);
    assert_eq!(shown["own_bonds"], 3);
    assert_eq!(shown["address"], "28:CD:C1:1A:00:C1");
    let unauthorised = answer(w.handle(&request("POST", "/api/v1/nodes/P/identity", &[], "")));
    assert_eq!(unauthorised.status, 401);
    assert_eq!(
        call("POST", "/api/v1/nodes/X/identity").0,
        409,
        "not connected"
    );
    assert_eq!(
        call("POST", "/api/v1/nodes/B/identity").0,
        409,
        "already shared"
    );
    assert_eq!(call("POST", "/api/v1/nodes/P/identity").0, 202);
    assert_eq!(drain(&p), vec![Message::IdentityPush(identity.clone())]);
    shared.radio_message("P", Message::IdentityPushed { status: 3 });
    assert_eq!(node("P")["identity"]["push"]["status"], "busy");
    shared.radio_message(
        "P",
        Message::PairResult {
            address: [1, 2, 3, 4, 5, 6],
            status: 0,
        },
    );
    assert_eq!(drain(&p), vec![Message::IdentityPush(identity)]);

    // A restart reads it back; no key byte in the state or the log.
    let again = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
    again.load_identity(Some(dir.join("identity.bin")));
    assert_eq!(again.identity().shared_address(), Some(A1));
    let text = w.state_json().to_string();
    assert!(
        !text.contains("a7a7") && !text.contains("A7A7") && !text.contains("167,167"),
        "{text}"
    );
    assert!(shared
        .logs
        .after(0)
        .iter()
        .all(|l| !l.text.to_ascii_lowercase().contains("a7a7") && !l.text.contains("167,167")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn flashing_a_board_needs_the_token_and_a_board() {
    let w = window();
    let url = "/api/v1/boards/E/flash";
    assert_eq!(answer(w.handle(&request("POST", url, &[], ""))).status, 401);
    let cross = request("POST", url, &[AUTH, ("Origin", "http://x.example")], "");
    assert_eq!(answer(w.handle(&cross)).status, 403);
    let none = answer(w.handle(&request("POST", url, &[AUTH], "")));
    assert_eq!(none.status, 409);
    assert!(body(&none)["error"].as_str().unwrap().contains("drive E:"));
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    assert_eq!(state["features"]["flashing"], true);
    assert_eq!(state["boot_boards"], json!([]));
}

#[test]
fn other_answers() {
    let w = window();
    let no_nodes = answer(w.handle(&request("POST", "/api/v1/scan", &[AUTH], "")));
    assert_eq!(no_nodes.status, 409);
    assert!(body(&no_nodes)["error"]
        .as_str()
        .unwrap()
        .starts_with("No node is connected"));
    let mut big = request("PATCH", "/api/v1/settings", &[AUTH], "");
    big.body_too_large = true;
    assert_eq!(answer(w.handle(&big)).status, 413);
    assert_eq!(
        w.handle(&request("GET", "/api/v1/events", &[AUTH], "")),
        Reply::Events
    );
    assert_eq!(
        answer(w.handle(&request("GET", "/nope", &[], ""))).status,
        404
    );
}

#[test]
fn signal_history_needs_the_token_and_a_device() {
    let w = window();
    let url = "/api/v1/signal?device=aa:bb:cc:dd:ee:01";
    assert_eq!(answer(w.handle(&request("GET", url, &[], ""))).status, 401);
    let missing = answer(w.handle(&request("GET", "/api/v1/signal", &[AUTH], "")));
    assert_eq!(missing.status, 400);
    let empty = answer(w.handle(&request("GET", url, &[AUTH], "")));
    let empty = body(&empty);
    assert_eq!(empty["nodes"], json!([]));
    assert_eq!(empty["window_s"], 600);
    w.shared
        .model()
        .signal
        .record("AA:BB:CC:DD:EE:01", "N1", Some(-61), Instant::now());
    let got = body(&answer(w.handle(&request("GET", url, &[AUTH], ""))));
    assert_eq!(got["nodes"][0]["node"], "N1");
    assert_eq!(got["nodes"][0]["points"][0][1], -61);
    // Another server may ask for it too.
    let (status, passed_on) = w.forwarded("GET", url, Vec::new());
    assert_eq!(status, 200);
    let passed_on: Value = serde_json::from_slice(&passed_on).unwrap();
    assert_eq!(passed_on["nodes"][0]["points"][0][1], -61);
}

#[test]
fn identify_goes_to_the_device_s_node_and_diagnose_reads_it() {
    use crate::tunnel::message::{DevConnected, IdSource, Transport};
    use crate::web::model::{Link, Presented};
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let pad = "28:CD:C1:00:00:A1";
    let call = |method: &str, action: &str| {
        let url = format!("/api/v1/devices/{pad}/{action}");
        answer(w.handle(&request(method, &url, &[AUTH], "")))
    };
    assert_eq!(
        route("POST", "/api/v1/devices/28:cd:c1:00:00:a1/identify"),
        Route::IdentifyDevice(pad.into())
    );
    assert_eq!(
        route("GET", "/api/v1/devices/28:cd:c1:00:00:a1/diagnose"),
        Route::DiagnoseDevice(pad.into())
    );
    let keys = "/api/v1/devices/28:cd:c1:00:00:a1/diagnose/keys";
    assert_eq!(route("GET", keys), Route::DiagnoseKeys(pad.into()));
    assert!(!lan::lan_allowed("GET", keys), "between servers only");
    assert_eq!(
        route("GET", "/api/v1/devices/28:cd:c1:00:00:a1/identify"),
        Route::WrongMethod
    );
    assert_eq!(call("POST", "identify").status, 404, "not connected");
    assert_eq!(call("GET", "diagnose").status, 404, "not connected");
    shared.model().node_found("N2", Link::Usb);
    let dev = DevConnected {
        dev: 2,
        transport: Transport::Classic,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
        id_source: IdSource::UsbIf,
        vendor_id: 0x054C,
        product_id: 0x09CC,
        version: 0,
        name: "Wireless Controller".into(),
        descriptor: Vec::new(),
    };
    let presented = Presented {
        dev: &dev,
        family: "DualShock 4",
        busid: "1-1",
    };
    shared.model().device_connected("N2", &presented);
    assert_eq!(call("POST", "identify").status, 409, "can't rumble");
    shared.model().device_can_identify("N2", 2, true);
    let identify = call("POST", "identify");
    assert_eq!(identify.status, 202);
    assert_eq!(body(&identify), json!({"identifying": true, "ms": 300}));
    assert_eq!(shared.take_identify("N2"), vec![dev.address]);
    assert!(shared.take_identify("N2").is_empty(), "taken once");
    let diagnose = call("GET", "diagnose");
    assert_eq!(diagnose.status, 200);
    assert_eq!(body(&diagnose)["link"], "usb");
    assert_eq!(body(&diagnose)["controls"], Value::Null);
    assert_eq!(call("GET", "diagnose/keys").status, 404);

    // Passed on by another server: what is typed only if it asks for it,
    // which it does for an admin.
    let keyboard = DevConnected {
        dev: 3,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA2],
        vendor_id: 0x046D,
        // Generic desktop, keyboard.
        descriptor: vec![0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0xC0],
        ..dev.clone()
    };
    let presented = Presented {
        dev: &keyboard,
        family: "Keyboard",
        busid: "1-2",
    };
    shared.model().device_connected("N2", &presented);
    let passed_on = |path: &str| {
        let path = format!("/api/v1/devices/28:CD:C1:00:00:A2/{path}");
        let (status, answer) = w.forwarded("GET", &path, Vec::new());
        assert_eq!(status, 200);
        serde_json::from_slice::<Value>(&answer).unwrap()
    };
    for path in ["diagnose", "diagnose?keys=1"] {
        let hidden = passed_on(path);
        assert_eq!(hidden["held"], Value::Null, "{path}");
        assert_eq!(hidden["keys_hidden"], true, "{path}");
    }
    assert_eq!(passed_on("diagnose/keys")["held"], json!([]));
}

#[test]
fn reconnects_go_to_the_device_s_node_and_bluetooth_needs_0_11_1() {
    use crate::tunnel::message::{DevConnected, IdSource, Transport};
    use crate::web::model::{Link, Presented};
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    let w = Window::new(shared.clone(), TOKEN.into(), PORT);
    let pad = "28:CD:C1:00:00:A1";
    let post = |action: &str| {
        let url = format!("/api/v1/devices/{pad}/{action}");
        answer(w.handle(&request("POST", &url, &[AUTH], "")))
    };
    let state = || w.state_json()["devices"][0].clone();
    assert_eq!(
        route("POST", "/api/v1/devices/28:cd:c1:00:00:a1/reconnect"),
        Route::ReconnectDevice(pad.into())
    );
    assert_eq!(
        route(
            "POST",
            "/api/v1/devices/28:cd:c1:00:00:a1/reconnect-bluetooth"
        ),
        Route::ReconnectBluetooth(pad.into())
    );
    assert_eq!(
        route("GET", "/api/v1/devices/28:cd:c1:00:00:a1/reconnect"),
        Route::WrongMethod
    );
    assert_eq!(
        route("POST", "/api/v1/devices/nope/reconnect"),
        Route::NotFound
    );
    assert_eq!(post("reconnect").status, 404, "unknown");
    assert_eq!(post("reconnect-bluetooth").status, 404, "unknown");

    // Two nodes; the device is on N2, on firmware 0.11.0.
    let (to_n1, n1) = std::sync::mpsc::channel();
    let (to_n2, n2) = std::sync::mpsc::channel();
    shared.node_attached("N1", to_n1);
    shared.node_attached("N2", to_n2);
    for (serial, firmware) in [("N1", [0, 11, 1]), ("N2", [0, 11, 0])] {
        shared.model().node_found(serial, Link::Usb);
        shared.model().node_hello(serial, firmware, 1, 4);
    }
    let dev = DevConnected {
        dev: 2,
        transport: Transport::Classic,
        address_type: 0,
        address: [0x28, 0xCD, 0xC1, 0x00, 0x00, 0xA1],
        id_source: IdSource::UsbIf,
        vendor_id: 0x054C,
        product_id: 0x09CC,
        version: 0,
        name: "Wireless Controller".into(),
        descriptor: Vec::new(),
    };
    let presented = Presented {
        dev: &dev,
        family: "DualShock 4",
        busid: "1-1",
    };
    shared.model().device_connected("N2", &presented);
    assert_eq!(state()["reconnect_bluetooth"], false);
    let old = post("reconnect-bluetooth");
    assert_eq!(old.status, 409);
    assert!(body(&old)["error"]
        .as_str()
        .unwrap()
        .starts_with("Update the node first"));
    assert!(n2.try_recv().is_err());

    // "Reconnect": left for N2's thread; nothing sent over the tunnel.
    let reconnect = post("reconnect");
    assert_eq!(reconnect.status, 202);
    assert_eq!(body(&reconnect), json!({"reconnecting": true}));
    assert!(shared.take_reconnects("N1").is_empty());
    assert_eq!(shared.take_reconnects("N2"), vec![dev.address]);
    assert!(shared.take_reconnects("N2").is_empty(), "taken once");

    // N2 updated: DEV_DROP goes to N2 only.
    shared.model().node_hello("N2", [0, 11, 1], 1, 4);
    assert_eq!(state()["reconnect_bluetooth"], true);
    assert_eq!(state()["bluetooth_reconnect"], Value::Null);
    assert_eq!(post("reconnect-bluetooth").status, 202);
    assert_eq!(
        n2.try_recv().unwrap(),
        Message::DevDrop {
            address: dev.address
        }
    );
    assert!(n1.try_recv().is_err());
    assert_eq!(state()["bluetooth_reconnect"], "asked");
    assert!(shared.bluetooth_drop_disconnected(&dev.address));
    assert!(
        !shared.bluetooth_drop_disconnected(&dev.address),
        "only the disconnect that follows"
    );
    shared.model().device_disconnected("N2", 2);
    assert_eq!(state()["bluetooth_reconnect"], "dropped");
    assert_eq!(state()["reconnect_bluetooth"], false, "not connected");
    assert_eq!(post("reconnect").status, 404, "not connected");
    shared.bluetooth_drop_back(&dev.address);
    assert_eq!(state()["bluetooth_reconnect"], "back");

    // A node that says it wasn't connected.
    shared.model().device_connected("N2", &presented);
    assert_eq!(post("reconnect-bluetooth").status, 202);
    shared.dev_dropped("N2", &dev.address, 1);
    assert_eq!(state()["bluetooth_reconnect"], "not_connected");
    assert!(!shared.bluetooth_drop_disconnected(&dev.address));

    let url = format!("/api/v1/devices/{pad}/reconnect");
    let unauthorised = answer(w.handle(&request("POST", &url, &[], "")));
    assert_eq!(unauthorised.status, 401);

    // Forgetting a connected device drops its link too, on its node
    // only (owner: Forget did nothing while the controller was on).
    while n2.try_recv().is_ok() {}
    assert_eq!(post("forget").status, 200);
    let sent: Vec<Message> = n2.try_iter().collect();
    assert!(sent.contains(&Message::DevDrop {
        address: dev.address
    }));
    assert!(!n1.try_iter().any(|m| matches!(m, Message::DevDrop { .. })));
    // Not connected: nothing to drop.
    shared.model().device_disconnected("N2", 2);
    assert!(!shared.drop_forgotten(&dev.address));
}
