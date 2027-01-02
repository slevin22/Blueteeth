//! Who may ask what: from this PC, over the network, as a guest, or passed on by
//! another server.

use std::net::IpAddr;

use serde_json::{json, Value};

use super::{
    answer, body, lan_request, lan_window, request, signed_in, signed_in_as, window, AUTH,
    LAN_ORIGIN, PHONE, PORT, TOKEN,
};
use crate::web::guests;
use crate::web::http::answers::Reply;
use crate::web::http::checks::{host_ok, origin_ok, OLD_TOKEN_HEADERS, TOKEN_HEADER};
use crate::web::http::cluster::client_may_ask;
use crate::web::http::routes::{route, Route, CODE_CHECK};
use crate::web::http::state::network_change;
use crate::web::http::{Asker, Incoming};
use crate::web::lan;
use crate::web::sent_keys::Say;

#[test]
fn a_clients_window_only_looks_joins_and_leaves() {
    for (method, path) in [
        ("GET", "/api/v1/state"),
        ("GET", "/api/v1/events"),
        ("GET", "/app.js"),
        ("POST", "/api/v1/computers"),
        ("POST", "/api/v1/computers/leave"),
        ("POST", "/api/v1/lan/sign-out"),
        ("POST", "/api/v1/devices/AA:BB:CC:DD:EE:FF/identify"),
        ("POST", "/api/v1/programs"),
        ("POST", "/api/v1/automations/asks/0000000a"),
    ] {
        assert!(client_may_ask(method, path), "{method} {path}");
    }
    for (method, path) in [
        ("PATCH", "/api/v1/settings"),
        ("PATCH", "/api/v1/devices/AA:BB:CC:DD:EE:FF"),
        ("POST", "/api/v1/pair/start"),
        ("DELETE", "/api/v1/computers/RC0000000000000B"),
        ("POST", "/api/v1/computers/RC0000000000000B/lost"),
        ("POST", "/api/v1/computers/RC0000000000000B/name"),
        ("POST", "/api/v1/nodes/2307530000006681/forget"),
        ("POST", "/api/v1/lan/code"),
        ("POST", "/api/v1/devices/AA:BB:CC:DD:EE:FF/forget"),
        ("POST", "/api/v1/devices/nope/identify"),
        ("POST", "/api/v1/automations"),
        ("PATCH", "/api/v1/automations/0000000a"),
    ] {
        assert!(!client_may_ask(method, path), "{method} {path}");
    }
}

#[test]
fn hosts_and_origins_are_checked() {
    assert!(host_ok(Some("127.0.0.1:47800"), PORT));
    assert!(host_ok(Some("localhost:47800"), PORT));
    assert!(!host_ok(Some("evil.example:47800"), PORT));
    assert!(!host_ok(Some("127.0.0.1"), PORT));
    assert!(!host_ok(None, PORT));
    assert!(origin_ok(None, PORT));
    assert!(origin_ok(Some("http://localhost:47800"), PORT));
    assert!(!origin_ok(Some("http://evil.example"), PORT));
    assert!(!origin_ok(Some("null"), PORT));

    let w = window();
    let mut bad = request("GET", "/", &[], "");
    bad.headers[0].1 = "rebound.example:47800".into();
    assert_eq!(answer(w.handle(&bad)).status, 403);
    let cross = request(
        "GET",
        "/api/v1/state",
        &[AUTH, ("Origin", "http://x.example")],
        "",
    );
    assert_eq!(answer(w.handle(&cross)).status, 403);
}

#[test]
fn the_token_can_be_turned_off_and_other_sites_stay_out() {
    let w = window();
    let state = || request("GET", "/api/v1/state", &[], "");
    assert_eq!(answer(w.handle(&state())).status, 401, "on by default");
    let off = request(
        "PATCH",
        "/api/v1/settings",
        &[AUTH],
        r#"{"advanced":{"tray_only":false}}"#,
    );
    assert_eq!(answer(w.handle(&off)).status, 200);
    assert_eq!(answer(w.handle(&state())).status, 200, "no token needed");
    // A browser says where a request comes from: another site is refused
    // even for a request it couldn't read the answer of.
    for site in ["cross-site", "same-site"] {
        let blind = request("GET", "/api/v1/state", &[("Sec-Fetch-Site", site)], "");
        assert_eq!(answer(w.handle(&blind)).status, 403, "{site}");
        let with_token = request(
            "GET",
            "/api/v1/state",
            &[AUTH, ("Sec-Fetch-Site", site)],
            "",
        );
        assert_eq!(
            answer(w.handle(&with_token)).status,
            403,
            "{site}, token or not"
        );
    }
    for site in ["same-origin", "none"] {
        let own = request("GET", "/api/v1/state", &[("Sec-Fetch-Site", site)], "");
        assert_eq!(answer(w.handle(&own)).status, 200, "{site}");
    }
}

#[test]
fn the_windows_own_page_is_given_the_token_on_refresh() {
    let w = window();
    let origin = format!("http://127.0.0.1:{PORT}");
    let own = [("Origin", origin.as_str())];
    let ask = answer(w.handle(&request("POST", "/api/v1/reopen", &own, "")));
    let given = body(&ask)["token"].as_str().unwrap().to_owned();
    assert_eq!(given, w.tokens.everyone, "never the administrators'");
    let page = [(TOKEN_HEADER, given.as_str())];
    assert_eq!(
        answer(w.handle(&request("GET", "/api/v1/state", &page, ""))).status,
        200
    );
    // Not without an Origin, not from elsewhere, not by GET.
    assert_eq!(
        answer(w.handle(&request("POST", "/api/v1/reopen", &[], ""))).status,
        403
    );
    let cross = [("Origin", "https://evil.example")];
    assert_eq!(
        answer(w.handle(&request("POST", "/api/v1/reopen", &cross, ""))).status,
        403
    );
    assert_eq!(
        answer(w.handle(&request("GET", "/api/v1/reopen", &own, ""))).status,
        405
    );
    let status = answer(w.handle(&request("GET", "/api/v1/status", &[AUTH], "")));
    assert_eq!(body(&status)["devices"], json!([]));
}

#[test]
fn only_an_administrators_programs_have_full_control() {
    let w = window();
    let everyone = w.tokens.everyone.clone();
    let page = [(TOKEN_HEADER, everyone.as_str())];
    let ask = |method: &str, path: &str, text: &str, administrator: bool| match w
        .handle_from(&request(method, path, &page, text), &|| administrator)
    {
        Reply::Answer(answer) => answer.status,
        Reply::Events => 200,
    };
    let device = "/api/v1/devices/28:CD:C1:00:00:A1";
    for (method, path, text) in [
        ("GET", "/api/v1/log", ""),
        ("GET", "/api/v1/logs", ""),
        ("GET", "/api/v1/logs/nodes", ""),
        ("GET", "/api/v1/logs/nodes/0a1b2c3d4e5f", ""),
        ("POST", "/api/v1/diagnostics", ""),
        ("GET", "/api/v1/adapters", ""),
        ("GET", "/api/v1/accounts", ""),
        ("GET", "/api/v1/mqtt", ""),
        ("GET", "/api/v1/radio?node=N1", ""),
        ("GET", &format!("{device}/diagnose"), ""),
        ("GET", &format!("{device}/diagnose/keys"), ""),
        ("POST", &format!("{device}/buttons"), r#"{"start":true}"#),
        ("POST", &format!("{device}/forget"), ""),
        ("POST", &format!("{device}/borrow"), "{}"),
        (
            "PATCH",
            &format!("{device}?x=1"),
            r#"{"computer":"this","name":"x"}"#,
        ),
        ("PATCH", "/api/v1/settings", r#"{"general":{}}"#),
        ("POST", "/api/v1/settings/reset", "{}"),
        ("POST", "/api/v1/pairings/export", "{}"),
        ("POST", "/api/v1/pairings/import", "{}"),
        ("POST", "/api/v1/accounts", "{}"),
        ("POST", "/api/v1/mqtt/password", "{}"),
        ("POST", "/api/v1/computers", "{}"),
        ("POST", "/api/v1/computers/join-code", ""),
        ("POST", "/api/v1/computers/leave", ""),
        ("POST", "/api/v1/scan", ""),
        ("POST", "/api/v1/pair", "{}"),
        ("POST", "/api/v1/lan/code", ""),
        ("POST", "/api/v1/nodes/N1/restart", ""),
        ("POST", "/api/v1/nodes/N1/update", ""),
        ("POST", "/api/v1/boards/E/flash", "{}"),
        ("POST", "/api/v1/serial/flash", "{}"),
        ("POST", "/api/v1/upgrade", "{}"),
        ("POST", "/api/v1/automations", "{}"),
        ("POST", "/api/v1/quick-switches", "{}"),
        ("POST", "/api/v1/rooms", "{}"),
        ("GET", "/api/v1/not-made-yet", ""),
    ] {
        assert_eq!(ask(method, path, text, false), 403, "{method} {path}");
    }
    for (method, path) in [
        ("GET", "/api/v1/state"),
        ("GET", "/api/v1/status"),
        ("GET", "/api/v1/settings"),
        ("GET", "/api/v1/events"),
    ] {
        assert_eq!(ask(method, path, "", false), 200, "{method} {path}");
    }
    // Moving a device passes; there is none here to move.
    let moved = format!("{device}/reconnect");
    assert_ne!(ask("POST", &moved, "", false), 403);
    let plays = r#"{"computer":"this"}"#;
    assert_eq!(ask("PATCH", device, plays, false), 200);
    // The same page in an administrator's browser.
    for path in ["/api/v1/log", "/api/v1/accounts", "/api/v1/adapters"] {
        assert_eq!(ask("GET", path, "", true), 200, "{path}");
    }
    // Without a token, limited whoever asks.
    let off = r#"{"advanced":{"tray_only":false}}"#;
    assert_eq!(ask("PATCH", "/api/v1/settings", off, true), 200);
    let bare = |path: &str| {
        let asked = request("GET", path, &[], "");
        answer(w.handle_from(&asked, &|| true)).status
    };
    assert_eq!(bare("/api/v1/state"), 200);
    assert_eq!(bare("/api/v1/log"), 403);
    // A wrong token is as none.
    let wrong = request("GET", "/api/v1/log", &[(TOKEN_HEADER, "0")], "");
    assert_eq!(answer(w.handle_from(&wrong, &|| true)).status, 403);
}

#[test]
fn the_api_needs_the_token() {
    let w = window();
    let none = answer(w.handle(&request("GET", "/api/v1/state", &[], "")));
    assert_eq!(none.status, 401);
    assert!(body(&none)["error"].is_string());
    let wrong = answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[(TOKEN_HEADER, "nope")],
        "",
    )));
    assert_eq!(wrong.status, 401);
    let header = answer(w.handle(&request("GET", "/api/v1/state", &[AUTH], "")));
    assert_eq!(header.status, 200);
    assert!(body(&header)["service"]["usbip"].is_boolean());
    // A tray from before a rename sends an old header name.
    for old in OLD_TOKEN_HEADERS {
        let old = answer(w.handle(&request("GET", "/api/v1/state", &[(old, TOKEN)], "")));
        assert_eq!(old.status, 200);
    }
    let status = answer(w.handle(&request("GET", "/api/v1/status", &[AUTH], "")));
    assert_eq!(body(&status)["devices"], json!([]));
    // A cookie is no way in: every server on 127.0.0.1 would be sent it.
    let cookie = format!("blueteeth_session={TOKEN}");
    let by_cookie = answer(w.handle(&request(
        "GET",
        "/api/v1/status",
        &[("Cookie", &cookie)],
        "",
    )));
    assert_eq!(by_cookie.status, 401);
    let file = answer(w.handle(&request("GET", "/app.js", &[], "")));
    assert_eq!(file.status, 200, "files need no token");
}

#[test]
fn no_cookie_is_ever_set() {
    let w = window();
    for url in [
        format!("/?token={TOKEN}"),
        "/".into(),
        "/?token=nope".into(),
    ] {
        let page = answer(w.handle(&request("GET", &url, &[], "")));
        assert_eq!(page.status, 200, "the page; the token goes after the #");
        assert!(page.headers.iter().all(|(n, _)| *n != "Set-Cookie"));
    }
    let state = answer(w.handle(&request("GET", "/api/v1/state", &[AUTH], "")));
    assert!(state.headers.iter().all(|(n, _)| *n != "Set-Cookie"));
}

/// Has no controllers to plug in.
struct NoPads;

impl guests::PadHost for NoPads {
    fn allowed(&self) -> bool {
        true
    }
    fn places(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    fn ready(&self) -> Result<(), String> {
        Ok(())
    }
    fn plug_pad(&self, _name: &str) -> Result<Box<dyn guests::Pad>, String> {
        Err("no controllers here".into())
    }
    fn tvs(&self) -> Vec<guests::RemoteTv> {
        vec![guests::RemoteTv {
            id: "0a0b0c0d".into(),
            name: "TV".into(),
            ready: true,
            buttons: vec!["Up"],
        }]
    }
    fn press(&self, _tv: &str, _button: &str, _guest: &str, _say: Say) {}
}

#[test]
fn a_guest_only_plays_and_only_an_admin_lets_it_choose_where() {
    const INVITE: &str = "/api/v1/guests/invite";
    let w = lan_window();
    guests::Guests::start(w.shared().guests(), Box::new(NoPads));
    let peer: IpAddr = PHONE.parse().unwrap();
    let ask = |cookie: &str, method: &str, url: &str, body: &str| {
        let headers = [LAN_ORIGIN, ("Cookie", cookie)];
        answer(w.handle_lan(&lan_request(method, url, &headers, body), peer))
    };
    let choosing = r#"{"choose": true}"#;
    let reader = signed_in_as(&w, lan::Role::ReadOnly);
    assert_eq!(ask(&reader, "POST", INVITE, "").status, 403);
    let operator = signed_in_as(&w, lan::Role::Operator);
    assert_eq!(
        ask(&operator, "POST", INVITE, "").status,
        403,
        "not by default"
    );
    let may_add = || body(&ask(&operator, "GET", "/api/v1/state", ""))["guests"]["may_add"].clone();
    assert_eq!(may_add(), false);
    let let_operators = |c: &mut crate::web::settings::Config| {
        c.settings.network.operators_add_phones = true;
        Ok(())
    };
    assert!(w.shared().edit_settings(let_operators).is_ok());
    assert_eq!(may_add(), true);
    assert_eq!(ask(&operator, "POST", INVITE, choosing).status, 403);
    let invite = ask(&operator, "POST", INVITE, "");
    assert_eq!(invite.status, 200);
    let link = body(&invite)["links"][0]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let code = link.split_once("/play.html#").unwrap().1.to_owned();
    let state = body(&ask(&operator, "GET", "/api/v1/state", "")).to_string();
    assert!(state.contains("open_s") && !state.contains(&code));

    let join = json!({ "code": code, "name": "Ana" }).to_string();
    let joined = body(&ask("", "POST", guests::JOIN, &join));
    assert_eq!(joined["choose"], false);
    let key = joined["key"].as_str().unwrap();
    let pad = json!({ "buttons": 0, "triggers": [0, 0], "sticks": [0, 0, 0, 0] });
    let input = json!({ "key": key, "pad": pad }).to_string();
    let played = ask("", "POST", guests::INPUT, &input);
    assert_eq!(played.status, 409, "known, but there's no controller");
    let typed = json!({ "key": key, "pad": pad, "keys": [[0, [4, 0, 0, 0, 0, 0]]] });
    let typed = ask("", "POST", guests::INPUT, &typed.to_string());
    assert_eq!(typed.status, 400, "no phone types");
    let place = json!({ "key": key }).to_string();
    assert_eq!(ask("", "POST", guests::PLACE, &place).status, 403);
    // Its key signs in to nothing.
    for cookie in [String::new(), format!("blueteeth_session={key}")] {
        assert_eq!(ask(&cookie, "GET", "/api/v1/state", "").status, 401);
        assert_eq!(ask(&cookie, "POST", INVITE, "").status, 401);
    }
    let admin = signed_in(&w);
    assert_eq!(ask(&admin, "POST", INVITE, choosing).status, 200);
    let remote = ask(&admin, "POST", INVITE, r#"{"remote": "0a0b0c0d"}"#);
    let link = body(&remote)["links"][0]["url"].to_string();
    let code = link.split_once("#tv.").unwrap().1.trim_matches('"');
    let join = json!({ "code": code }).to_string();
    let joined = body(&ask("", "POST", guests::JOIN, &join));
    assert_eq!(joined["remote"], true);
    let input = json!({ "key": joined["key"], "remote": ["Up"] }).to_string();
    let said = body(&ask("", "POST", guests::INPUT, &input));
    assert_eq!(
        said,
        json!({ "tv": "TV", "ready": true, "buttons": ["Up"] })
    );
    let typing = ask(&admin, "POST", INVITE, r#"{"keyboard": true}"#);
    assert_eq!(typing.status, 400, "nobody's invite does that");
}

#[test]
fn a_device_cant_shut_itself_out() {
    let w = lan_window();
    let peer: IpAddr = PHONE.parse().unwrap();
    let admin = signed_in(&w);
    let block = |subnet: &str| {
        let change = json!({ "network": { "block_subnets": [subnet] } }).to_string();
        let headers = [LAN_ORIGIN, ("Cookie", admin.as_str())];
        let asked = lan_request("PATCH", "/api/v1/settings", &headers, &change);
        answer(w.handle_lan(&asked, peer)).status
    };
    // Whatever network this runs on, the phone's is let in.
    let allow = json!({ "network": { "allow_subnets": ["192.168.1.0/24"] } });
    w.shared().config().patch_settings(&allow).unwrap();
    assert_eq!(block("192.168.1.0/24"), 409);
    assert_eq!(block("10.0.0.0/8"), 200);
    assert_eq!(block("nowhere"), 400);
    let odd = network_change("/api/v1/settings", b"[1]", "RC00");
    assert_eq!(odd, None);
}

#[test]
fn the_network_needs_a_sign_in_and_its_own_host_and_origin() {
    let w = lan_window();
    let peer: IpAddr = PHONE.parse().unwrap();
    // The page itself, yes; the API, not without a session.
    assert_eq!(
        answer(w.handle_lan(&lan_request("GET", "/", &[], ""), peer)).status,
        200
    );
    let refused = answer(w.handle_lan(&lan_request("GET", "/api/v1/state", &[], ""), peer));
    assert_eq!(refused.status, 401);
    assert_eq!(body(&refused)["sign_in"], true);
    // Not the window token either.
    let refused = answer(w.handle_lan(&lan_request("GET", "/api/v1/state", &[AUTH], ""), peer));
    assert_eq!(refused.status, 401);
    // The local host or another one, refused.
    for host in [
        "127.0.0.1:47800",
        "127.0.0.1:47801",
        "192.168.1.20:47800",
        "evil.example:47801",
    ] {
        let mut r = lan_request("GET", "/", &[], "");
        r.headers[0].1 = host.into();
        assert_eq!(answer(w.handle_lan(&r, peer)).status, 403, "{host}");
    }

    let cookie = signed_in(&w);
    let with = |method: &str, url: &str, extra: &[(&str, &str)], body: &str| {
        let mut headers = vec![("Cookie", cookie.as_str())];
        headers.extend_from_slice(extra);
        answer(w.handle_lan(&lan_request(method, url, &headers, body), peer))
    };
    let state = with("GET", "/api/v1/state", &[], "");
    assert_eq!(state.status, 200);
    let lan = &body(&state)["lan"];
    assert_eq!(lan["here"], "lan");
    assert_eq!(lan["sessions"][0]["id"], lan["session"], "an admin's");
    // Changes need the HTTPS origin.
    assert_eq!(with("PATCH", "/api/v1/settings", &[], "{}").status, 403);
    // What this PC signs and where a password goes: only on this PC.
    for body in [
        r#"{"advanced": {"firmware_file": "x.uf2"}}"#,
        r#"{"roaming": {"grace_s": 5}, "mqtt": {"tls": false}}"#,
        r#"{"access": {"oidc": {"allowed": ["me@example.com"]}}}"#,
    ] {
        let refused = with("PATCH", "/api/v1/settings", &[LAN_ORIGIN], body);
        assert_eq!(refused.status, 403, "{body}");
    }
    let taken = r#"{"roaming": {"grace_s": 5}}"#;
    let taken = with("PATCH", "/api/v1/settings", &[LAN_ORIGIN], taken);
    assert_eq!(taken.status, 200);
    let flash = with("POST", "/api/v1/serial/flash", &[LAN_ORIGIN], "{}");
    assert_eq!(flash.status, 403);
    assert_eq!(
        with(
            "PATCH",
            "/api/v1/settings",
            &[("Origin", "http://192.168.1.20:47801")],
            "{}"
        )
        .status,
        403
    );
    assert_eq!(
        with(
            "PATCH",
            "/api/v1/settings",
            &[("Origin", "https://evil.example")],
            "{}"
        )
        .status,
        403
    );
    let changed = with(
        "PATCH",
        "/api/v1/settings",
        &[LAN_ORIGIN],
        r#"{"general":{"theme":"light"}}"#,
    );
    assert_eq!(changed.status, 200, "{:?}", body(&changed));

    // Signing out ends the session and clears the cookie.
    let out = with("POST", "/api/v1/lan/sign-out", &[LAN_ORIGIN], "");
    assert_eq!(out.status, 200);
    assert!(out
        .headers
        .iter()
        .any(|(n, v)| *n == "Set-Cookie" && v.contains("Max-Age=0")));
    assert_eq!(with("GET", "/api/v1/state", &[], "").status, 401);
}

#[test]
fn what_only_this_pc_may_do_is_refused_over_the_network() {
    let w = lan_window();
    let peer: IpAddr = PHONE.parse().unwrap();
    let cookie = signed_in(&w);
    for (method, url) in [
        ("POST", "/api/v1/pairings/export"),
        ("GET", "/api/v1/adapters"),
        ("POST", "/api/v1/adapters/0123456789ab/use"),
        ("POST", "/api/v1/adapters/0123456789ab/stop"),
        ("POST", "/api/v1/adapters/0123456789ab/remove"),
        ("POST", "/api/v1/adapters/0123456789ab/restart"),
        ("POST", "/api/v1/pairings/import"),
        ("POST", "/api/v1/settings/reset"),
        ("POST", "/api/v1/boards/E/flash"),
        ("POST", "/api/v1/computers"),
        ("POST", "/api/v1/computers/join-code"),
        ("DELETE", "/api/v1/computers/0123456789abcdef"),
        ("POST", "/api/v1/somewhere-new"),
    ] {
        let reply = answer(w.handle_lan(
            &lan_request(method, url, &[("Cookie", &cookie), LAN_ORIGIN], "{}"),
            peer,
        ));
        assert_eq!(reply.status, 403, "{method} {url}");
        assert_eq!(body(&reply)["error"], "Only on this PC", "{method} {url}");
    }
    // Without a session too, and before anything else.
    let reply = answer(w.handle_lan(
        &lan_request("POST", "/api/v1/settings/reset", &[LAN_ORIGIN], ""),
        peer,
    ));
    assert_eq!(reply.status, 403);
}

#[test]
fn requests_are_screened_before_their_body() {
    let w = window();
    let mut stranger = request("POST", "/api/v1/settings", &[], "");
    stranger.body.clear();
    let screened = |r: &Incoming| w.screen(r, &|| false).map_err(|refused| refused.status);
    assert_eq!(screened(&stranger), Err(401));
    let mut rebound = request("GET", "/", &[], "");
    rebound.headers[0].1 = "rebound.example:47800".into();
    assert_eq!(screened(&rebound), Err(403));
    let settings = request("PATCH", "/api/v1/settings", &[AUTH], "");
    assert_eq!(screened(&settings), Ok(Asker::Pc));
    assert!(screened(&request("GET", "/app.js", &[], "")).is_ok());
}

#[test]
fn another_server_may_pass_on_node_pairing_and_adapter_actions_only() {
    let w = window();
    // Pairing actions run here (and say why they can't: no node).
    let (status, _) = w.forwarded("POST", "/api/v1/scan", b"{\"nodes\": [\"N1\"]}".to_vec());
    assert_eq!(status, 409);
    for path in ["/api/v1/scan", "/api/v1/scan/results"] {
        let (status, _) = w.forwarded("DELETE", path, Vec::new());
        assert_eq!(status, 200, "{path}");
    }
    let (status, _) = w.forwarded("DELETE", "/api/v1/pair", Vec::new());
    assert_ne!(status, 403);
    // This PC's adapters (one that isn't there can't be restarted).
    let (status, _) = w.forwarded("GET", "/api/v1/adapters", Vec::new());
    assert_eq!(status, 200);
    let (status, _) = w.forwarded("POST", "/api/v1/adapters/0123456789ab/restart", Vec::new());
    assert_eq!(status, 409);
    // Upgrading it (a test program wasn't installed, so it says it can't).
    let (status, said) = w.forwarded("POST", "/api/v1/upgrade", b"{}".to_vec());
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&said));
    // Nothing else: not every server from another one either.
    let (status, _) = w.forwarded("POST", "/api/v1/upgrade/all", b"{}".to_vec());
    assert_eq!(status, 403);
    let (status, _) = w.forwarded("PATCH", "/api/v1/settings", b"{}".to_vec());
    assert_eq!(status, 403);
    let (status, _) = w.forwarded("POST", "/api/v1/accounts", b"{}".to_vec());
    assert_eq!(status, 403);
}

#[test]
fn a_client_passes_on_only_what_its_window_does() {
    let w = window();
    let pad = "/api/v1/devices/28:CD:C1:00:00:A1";
    for (method, path) in [
        ("POST", "/api/v1/upgrade"),
        ("POST", "/api/v1/UPGRADE?x=1"),
        ("POST", CODE_CHECK),
        ("GET", "/api/v1/adapters"),
        ("POST", "/api/v1/adapters/0123456789ab/use"),
        ("GET", "/api/v1/log?after=0"),
        ("GET", "/api/v1/logs/2026-12-25"),
        ("POST", "/api/v1/diagnostics"),
        ("POST", "/api/v1/scan"),
        ("POST", "/api/v1/pair"),
        ("POST", "/api/v1/pair/input"),
        ("POST", "/api/v1/nodes/N1/update"),
        ("POST", "/api/v1/nodes/N1/wifi"),
        ("POST", "/api/v1/nodes/N1/bluetooth"),
        ("POST", "/api/v1/nodes/N1/identify"),
        ("POST", &format!("{pad}/forget")),
        ("POST", &format!("{pad}/buttons")),
        ("GET", "/api/v1/settings"),
    ] {
        let (status, said) = w.forwarded_by_client(method, path, b"{}".to_vec());
        assert_eq!(status, 403, "{method} {path}");
        assert!(String::from_utf8_lossy(&said).contains("only a server"));
    }
    for (method, path) in [
        ("POST", format!("{pad}/identify")),
        ("POST", "/api/v1/automations/asks/0000000a".into()),
        ("GET", format!("/api/v1/signal?device={}", &pad[16..])),
        ("GET", format!("{pad}/diagnose")),
        ("GET", format!("{pad}/diagnose/keys")),
    ] {
        let (status, _) = w.forwarded_by_client(method, &path, br#"{"yes":true}"#.to_vec());
        assert_ne!(status, 403, "{method} {path}");
    }
}

#[test]
fn upgrading_is_for_admins_and_takes_nothing_from_the_request() {
    use crate::web::lan::{lan_allowed, role_allows, Role};
    let w = window();
    for path in ["/api/v1/upgrade", "/api/v1/upgrade/all"] {
        assert_eq!(route("GET", path), Route::WrongMethod);
        let no_token = answer(w.handle(&request("POST", path, &[], "{}")));
        assert_eq!(no_token.status, 401, "{path}");
        assert!(lan_allowed("POST", path));
        assert!(role_allows(Role::Admin, "POST", path));
        assert!(!role_allows(Role::Operator, "POST", path));
        assert!(!role_allows(Role::ReadOnly, "POST", path));
        assert!(!client_may_ask("POST", path));
        // Whatever the body says, the answer is about this server.
        for body in ["", "nonsense", r#"{"url": "https://evil.example/x"}"#] {
            let said = answer(w.handle(&request("POST", path, &[AUTH], body)));
            assert_eq!(said.status, 409, "{path} {body}");
        }
    }
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    let upgrade = &state["update"]["upgrade"];
    assert!(upgrade["why_not"].is_string());
    assert_eq!(upgrade["one"], Value::Null);
    assert_eq!(upgrade["all"], Value::Null);
}

#[test]
fn logs_and_diagnostics_are_passed_on_and_nothing_else_new() {
    let w = window();
    w.shared.logs.push("info", "hello".into());
    let (status, said) = w.forwarded("GET", "/api/v1/log?after=0", Vec::new());
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&said).contains("hello"));
    assert_eq!(w.forwarded("GET", "/api/v1/logs", Vec::new()).0, 200);
    let (status, said) = w.forwarded("POST", "/api/v1/diagnostics", Vec::new());
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&said).contains("== Log"));
    // A capture is started and read the same way.
    let ten = br#"{"seconds":600}"#.to_vec();
    assert_eq!(w.forwarded("POST", "/api/v1/capture", ten).0, 200);
    w.shared.logs.push("info", "during it".into());
    w.shared
        .capture_step("N1", 0, 0, 1, &[4, 10, 5, 4, 3, 2, 1, 2, 8, 0x25, 0, 1]);
    let (status, said) = w.forwarded("GET", "/api/v1/capture?after=0&log=0", Vec::new());
    assert_eq!(status, 200);
    let said: Value = serde_json::from_slice(&said).unwrap();
    assert_eq!(said["running"], true);
    assert_eq!(said["attempts"][0]["address"], "02:01:02:03:04:05");
    assert!(said["log"].to_string().contains("during it"));
    assert_eq!(w.forwarded("GET", "/api/v1/settings", Vec::new()).0, 403);
    // Another server's: asked, not answered from here.
    let get = |url: &str| answer(w.handle(&request("GET", url, &[AUTH], "")));
    let other = get("/api/v1/log?after=0&server=RCE221F333038B00");
    assert_eq!(other.status, 502, "not connected");
    assert_eq!(get("/api/v1/log?server=../x").status, 404);
    let own = format!("/api/v1/log?server={}", w.shared.computers().own_id());
    assert_eq!(get(&own).status, 200);
    assert_eq!(get("/api/v1/logs/..%2Fsecrets").status, 404);
    // The software nodes' own logs, the same way. What there is depends on the
    // PC the tests run on, and whether they may read it.
    for path in [
        "/api/v1/logs/nodes",
        "/api/v1/logs/nodes/0a1b2c3d4e5f?from=0",
    ] {
        assert_ne!(w.forwarded("GET", path, Vec::new()).0, 403, "{path}");
    }
    let other = get("/api/v1/logs/nodes?server=RCE221F333038B00");
    assert_eq!(other.status, 502, "not connected");
    assert_eq!(get("/api/v1/logs/nodes/..%2Fsecrets").status, 404);
}

#[test]
fn only_an_admin_turns_a_microphone_on() {
    const PATH: &str = "/api/v1/devices/AA:BB:CC:DD:EE:FF";
    let w = lan_window();
    let peer: IpAddr = PHONE.parse().unwrap();
    let ask = |role, patch| {
        let cookie = signed_in_as(&w, role);
        let headers = [LAN_ORIGIN, ("Cookie", cookie.as_str())];
        answer(w.handle_lan(&lan_request("PATCH", PATH, &headers, patch), peer))
    };
    let on = r#"{"microphone": true}"#;
    let refused = ask(lan::Role::Operator, on);
    assert_eq!(refused.status, 403);
    assert!(body(&refused).to_string().contains("microphone"));
    assert_ne!(
        ask(lan::Role::Operator, r#"{"microphone": false}"#).status,
        403
    );
    assert_ne!(ask(lan::Role::Admin, on).status, 403);
}
