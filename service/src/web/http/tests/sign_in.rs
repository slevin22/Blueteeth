//! Signing in from other devices, and the accounts.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use serde_json::{json, Value};

use super::{
    answer, body, lan_request, lan_window, request, signed_in, signed_in_as, AUTH, LAN_ORIGIN,
    PHONE, PORT, TOKEN,
};
use crate::web::http::answers::SECURITY_HEADERS;
use crate::web::http::{Answer, Asker, Window};
use crate::web::lan;
use crate::web::logs::LogRing;
use crate::web::settings::Config;
use crate::web::{accounts, oidc, Shared};

#[test]
fn the_phone_address_has_a_qr_code_for_admins() {
    let w = lan_window();
    let url = "/api/v1/lan/qr.svg?u=https%3A%2F%2F192.168.1.20%3A47801";
    // The token is needed, like the rest of the API.
    assert_eq!(answer(w.handle(&request("GET", url, &[], ""))).status, 401);
    let svg = answer(w.handle(&request("GET", url, &[AUTH], "")));
    assert_eq!(svg.status, 200);
    assert_eq!(svg.content_type, Some("image/svg+xml"));
    assert!(String::from_utf8(svg.body).unwrap().contains("<svg"));
    // Only the addresses the service lists: never other text.
    for other in [
        "/api/v1/lan/qr.svg?u=https%3A%2F%2Fevil.example%3A47801",
        "/api/v1/lan/qr.svg?u=hello",
        "/api/v1/lan/qr.svg?u=%zz",
        "/api/v1/lan/qr.svg",
    ] {
        assert_eq!(
            answer(w.handle(&request("GET", other, &[AUTH], ""))).status,
            404,
            "{other}"
        );
    }
    assert_eq!(
        answer(w.handle(&request("POST", url, &[AUTH], ""))).status,
        405
    );
    // An admin's browser gets it too, an operator's doesn't, nor does
    // one that isn't signed in.
    let phone = |headers: &[(&str, &str)]| {
        let asked = lan_request("GET", url, headers, "");
        answer(w.handle_lan(&asked, PHONE.parse().unwrap())).status
    };
    let (admin, operator) = (signed_in(&w), signed_in_as(&w, lan::Role::Operator));
    assert_eq!(phone(&[("Cookie", &admin)]), 200);
    assert_eq!(phone(&[("Cookie", &operator)]), 403);
    assert_eq!(phone(&[]), 401);
    // Images from this server are allowed by the page's rules.
    let csp = SECURITY_HEADERS[0].1;
    assert!(csp.contains("img-src 'self' data:"), "{csp}");
}

#[test]
fn blueteeth_accounts_are_managed_here_and_signed_in_with_on_the_network() {
    let w = lan_window();
    let peer: IpAddr = PHONE.parse().unwrap();
    let here = |method: &str, url: &str, body: &str| {
        answer(w.handle(&request(method, url, &[AUTH], body)))
    };
    assert_eq!(here("GET", accounts::API, "").status, 200);
    assert_eq!(body(&here("GET", accounts::API, ""))["accounts"], json!([]));
    assert_eq!(
        here(
            "POST",
            accounts::API,
            r#"{"user": "a b", "password": "longenough"}"#
        )
        .status,
        400
    );
    assert_eq!(
        here(
            "POST",
            accounts::API,
            r#"{"user": "ana", "password": "short"}"#
        )
        .status,
        400
    );
    // Without the shared table (no computer id in a test), nothing is
    // kept, so nothing is said to be.
    assert_eq!(
        here(
            "POST",
            accounts::API,
            r#"{"user": "ana", "password": "longenough"}"#
        )
        .status,
        503
    );
    assert_eq!(here("DELETE", "/api/v1/accounts/ana", "").status, 404);
    assert_eq!(here("PUT", accounts::API, "{}").status, 405);
    // Never from another device, even signed in.
    let lan = |method: &str, url: &str| {
        answer(w.handle_lan(&lan_request(method, url, &[LAN_ORIGIN], ""), peer)).status
    };
    assert_ne!(lan("GET", accounts::API), 200);
    assert_ne!(lan("DELETE", "/api/v1/accounts/ana"), 200);

    let post = |body: &str| {
        answer(w.handle_lan(
            &lan_request("POST", accounts::SIGN_IN, &[LAN_ORIGIN], body),
            peer,
        ))
    };
    let pw = r#"{"user": "ana", "password": "longenough"}"#;
    assert_eq!(post(pw).status, 404, "off");
    let on = r#"{"access": {"local": {"on": true}}}"#;
    assert_eq!(here("PATCH", "/api/v1/settings", on).status, 200);
    let state = answer(w.handle_lan(&lan_request("GET", "/api/v1/state", &[], ""), peer));
    assert_eq!(
        body(&state)["accounts"],
        json!([{ "label": "Sign in with a user name", "form": accounts::SIGN_IN }])
    );
    // No such account: refused like a wrong password, no session.
    let wrong = post(pw);
    assert_eq!(wrong.status, 403);
    assert!(!wrong.headers.iter().any(|(n, _)| *n == "Set-Cookie"));
}

#[test]
fn an_account_sign_in_is_offered_only_once_set_up() {
    let w = lan_window();
    let peer: IpAddr = PHONE.parse().unwrap();
    let get = |url: &str| answer(w.handle_lan(&lan_request("GET", url, &[], ""), peer));
    let refused = get("/api/v1/state");
    assert_eq!(body(&refused)["accounts"], json!([]));
    assert_eq!(get(oidc::START).status, 404);
    assert_eq!(get(oidc::BACK).status, 404);
    let post = |body: &str| {
        answer(w.handle_lan(
            &lan_request("POST", accounts::SIGN_IN, &[LAN_ORIGIN], body),
            peer,
        ))
    };
    assert_eq!(post(r#"{"user": "ana", "password": "pw"}"#).status, 404);
    let ldap_on = r#"{"access": {"ldap": {"on": true, "name": "Home directory",
        "url": "ldaps://dir.invalid", "user_dn": "uid={user},dc=example,dc=com",
        "allowed": ["ana"]}}}"#;
    let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], ldap_on)));
    assert_eq!(set.status, 200, "{}", String::from_utf8_lossy(&set.body));
    assert_eq!(
        body(&get("/api/v1/state"))["accounts"],
        json!([{ "label": "Sign in with Home directory", "form": accounts::SIGN_IN }])
    );
    // An empty password would bind as nobody: never sent.
    assert_eq!(post(r#"{"user": "ana", "password": ""}"#).status, 400);
    assert_eq!(post(r#"{"user": "a,b", "password": "pw"}"#).status, 400);
    // No Origin, no sign-in.
    let bare = lan_request(
        "POST",
        accounts::SIGN_IN,
        &[],
        r#"{"user": "ana", "password": "pw"}"#,
    );
    assert_eq!(answer(w.handle_lan(&bare, peer)).status, 403);
    // A directory that can't be found: no session.
    let failed = post(r#"{"user": "ana", "password": "pw"}"#);
    assert_eq!(failed.status, 502);
    assert!(!failed.headers.iter().any(|(n, _)| *n == "Set-Cookie"));
    let off = r#"{"access": {"ldap": {"on": false}}}"#;
    assert_eq!(
        answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], off))).status,
        200
    );
    let on = r#"{"access": {"oidc": {"on": true, "name": "Authentik",
        "issuer": "https://auth.example.com/o/bt/", "client_id": "blueteeth",
        "allowed": ["group:family"]}}}"#;
    let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], on)));
    assert_eq!(set.status, 200, "{}", String::from_utf8_lossy(&set.body));
    let refused = get("/api/v1/state");
    assert_eq!(
        body(&refused)["accounts"],
        json!([{ "label": "Sign in with Authentik", "start": oidc::START }])
    );
    // A sign-in another browser started isn't ended in this one, and
    // stays for that one.
    let settings = w.shared.config().settings.access.oidc.clone();
    let (_, state) = w
        .oidc
        .start(
            &settings,
            oidc::Discovery {
                issuer: settings.issuer.clone(),
                authorization_endpoint: "https://auth.example.com/a".into(),
                token_endpoint: "https://auth.invalid/t".into(),
            },
            "https://192.168.1.20:47801/back",
            false,
            Instant::now(),
        )
        .unwrap();
    let theirs = get(&format!("{}?code=c&state={state}", oidc::BACK));
    assert_eq!(theirs.status, 400);
    assert!(w.oidc.take(&state, Instant::now()).is_some());
    // Back from the provider with a state this PC never gave: no session.
    let back = get(&format!("{}?code=c&state=made-up", oidc::BACK));
    assert_eq!(back.status, 400);
    assert!(!back.headers.iter().any(|(n, _)| *n == "Set-Cookie"));
    let said = get(&format!("{}?error=access_denied%3Cb%3E", oidc::BACK));
    assert_eq!(said.status, 403);
    let page = String::from_utf8_lossy(&said.body);
    assert!(
        page.contains("Authentik said: access_denied&lt;b&gt;"),
        "{page}"
    );
    // http:// issuers aren't taken.
    let plain = on.replace("https://auth", "http://auth");
    let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], &plain)));
    assert_eq!(set.status, 400);
}

#[test]
fn one_device_starts_only_so_many_provider_sign_ins() {
    let w = lan_window();
    let on = r#"{"access": {"oidc": {"on": true, "name": "Authentik",
        "issuer": "https://auth.invalid/", "client_id": "blueteeth"}}}"#;
    let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], on)));
    assert_eq!(set.status, 200);
    let start = |from: &str| {
        let get = lan_request("GET", oidc::START, &[], "");
        answer(w.handle_lan(&get, from.parse().unwrap()))
    };
    for _ in 0..lan::IP_TRIES {
        assert_eq!(start(PHONE).status, 502, "no such provider");
    }
    let refused = start(PHONE);
    assert_eq!(refused.status, 429);
    assert!(refused.headers.iter().any(|(n, _)| *n == "Retry-After"));
    // Others still can, and nothing was paused.
    assert_eq!(start("192.168.1.31").status, 502);
    assert!(w.lan.paused_s(Instant::now()).is_none());
}

#[test]
fn a_new_password_or_list_signs_out_whom_it_should_at_once() {
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    shared.start_computers(None);
    shared.start_sharing(None, None);
    shared.config().settings.access.local.on = true;
    let w = Window::new(shared, TOKEN.into(), PORT);
    w.lan.set_status(
        lan::Status {
            running: true,
            names: vec!["192.168.1.20".into()],
            ..lan::Status::default()
        },
        None,
    );
    let set = |user: &str, password: &str| {
        let body = json!({ "user": user, "password": password }).to_string();
        let set = request("POST", accounts::API, &[AUTH], &body);
        assert_eq!(answer(w.handle(&set)).status, 200);
    };
    let sign_in = |user: &str| {
        let body = json!({ "user": user, "password": "longenough" }).to_string();
        let ask = lan_request("POST", accounts::SIGN_IN, &[LAN_ORIGIN], &body);
        let reply = answer(w.handle_lan(&ask, PHONE.parse().unwrap()));
        assert_eq!(reply.status, 200);
        let cookie = reply.headers.iter().find(|(n, _)| *n == "Set-Cookie");
        cookie.unwrap().1.split(';').next().unwrap().to_owned()
    };
    let asks = |cookie: &str, url: &str| {
        let ask = lan_request("GET", url, &[("Cookie", cookie)], "");
        answer(w.handle_lan(&ask, PHONE.parse().unwrap())).status
    };
    let state = "/api/v1/state";
    set("ana", "longenough");
    set("ben", "longenough");
    let (ana, ben, code) = (sign_in("ana"), sign_in("ben"), signed_in(&w));
    assert_eq!(asks(&ana, "/api/v1/log?after=0"), 200);
    w.shared.config().settings.access.roles.admins = vec!["ben".into()];
    assert_eq!(asks(&ana, "/api/v1/log?after=0"), 403, "only looks now");
    assert_eq!(asks(&ben, "/api/v1/log?after=0"), 200);
    set("ana", "another one");
    assert_eq!(asks(&ana, state), 401);
    assert_eq!(asks(&ben, state), 200);
    w.shared.computers().set_account("ben", None);
    assert_eq!(asks(&ben, state), 401);
    assert_eq!(asks(&code, state), 200, "no account's");
}

#[test]
fn an_account_with_an_at_sign_can_be_removed() {
    let shared = Arc::new(Shared::new(
        Config::default(),
        None,
        Arc::new(LogRing::default()),
    ));
    shared.start_computers(None);
    shared.start_sharing(None, None);
    let w = Window::new(shared, TOKEN.into(), PORT);
    let ask = |method: &str, url: &str, body: &str| {
        answer(w.handle(&request(method, url, &[AUTH], body)))
    };
    let ana = r#"{"user": "ana@home", "password": "longenough"}"#;
    assert_eq!(ask("POST", accounts::API, ana).status, 200);
    // As the page's encodeURIComponent writes it.
    let removed = ask("DELETE", "/api/v1/accounts/ana%40home", "");
    assert_eq!(removed.status, 200);
    assert_eq!(body(&removed)["accounts"], json!([]));
}

#[test]
fn a_shared_state_shows_the_sign_ins_to_admins_only() {
    let w = lan_window();
    let cookie = signed_in_as(&w, lan::Role::Operator);
    let id = {
        let cookies = [cookie.as_str()];
        let phone = PHONE.parse().unwrap();
        w.lan
            .session(&cookies, phone, Instant::now(), SystemTime::now())
            .unwrap()
    };
    w.lan.open_code(Instant::now()).unwrap();
    // This PC's window first, then the phone's, from the same state.
    for _ in 0..2 {
        let pc = w.recent_state_for(&Asker::Pc);
        assert_eq!(pc["lan"]["sessions"][0]["id"], id.as_str());
        assert!(pc["lan"]["code_open_s"].is_u64());
        let phone = w.recent_state_for(&Asker::Lan(id.clone()));
        assert_eq!(phone["lan"]["here"], "lan");
        assert_eq!(phone["lan"]["session"], id.as_str());
        // Its own account only.
        assert!(phone["lan"]["account"].is_string());
        let role = w.lan.role_of(&id, SystemTime::now());
        assert_eq!(phone["lan"]["role"], json!(role));
        assert_eq!(pc["lan"]["role"], Value::Null);
        assert_eq!(phone["lan"]["account"], pc["lan"]["sessions"][0]["account"]);
        for hidden in ["sessions", "code_open_s", "paused_s"] {
            assert!(phone["lan"].get(hidden).is_none(), "{hidden}");
        }
    }
    // An admin's gets them, and an operator's still doesn't after it.
    let admin = signed_in(&w);
    let admin = w
        .lan
        .session(
            &[admin.as_str()],
            PHONE.parse().unwrap(),
            Instant::now(),
            SystemTime::now(),
        )
        .unwrap();
    let shown = w.recent_state_for(&Asker::Lan(admin));
    assert_eq!(shown["lan"]["sessions"].as_array().unwrap().len(), 2);
    let phone = w.recent_state_for(&Asker::Lan(id.clone()));
    assert!(phone["lan"].get("sessions").is_none());
    // One whose session has ended is no admin.
    let gone = w.recent_state_for(&Asker::Lan("gone".into()));
    assert!(gone["lan"].get("sessions").is_none());
    for own in ["lan", "update"] {
        assert!(w.shared.recent_state().get(own).is_none(), "{own}");
    }
}

#[test]
fn an_admin_on_another_device_signs_others_in() {
    let w = lan_window();
    let peer: IpAddr = PHONE.parse().unwrap();
    let sign_in = |digits: &str| {
        answer(w.handle_lan(
            &lan_request(
                "POST",
                "/api/v1/lan/sign-in",
                &[LAN_ORIGIN],
                &format!("{{\"code\":\"{digits}\"}}"),
            ),
            peer,
        ))
    };
    let cookie_of = |reply: &Answer| {
        let (_, set) = reply
            .headers
            .iter()
            .find(|(n, _)| *n == "Set-Cookie")
            .unwrap();
        set.split(';').next().unwrap().to_owned()
    };
    let code = answer(w.handle(&request("POST", "/api/v1/lan/code", &[AUTH], "")));
    let first = cookie_of(&sign_in(body(&code)["code"].as_str().unwrap()));
    let ask = |method: &str, url: &str, headers: &[(&str, &str)]| {
        answer(w.handle_lan(&lan_request(method, url, headers, ""), peer))
    };

    // That browser shows a code, which signs in another.
    let signed_in = [("Cookie", first.as_str()), LAN_ORIGIN];
    let code = ask("POST", "/api/v1/lan/code", &signed_in);
    assert_eq!(code.status, 200);
    assert_eq!(sign_in(body(&code)["code"].as_str().unwrap()).status, 200);
    let lan = body(&ask("GET", "/api/v1/state", &signed_in))["lan"].clone();
    assert_eq!(lan["here"], "lan");
    assert_eq!(lan["sessions"].as_array().unwrap().len(), 2);

    // And signs it out again.
    let other = lan["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] != lan["session"])
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let url = format!("/api/v1/lan/sessions/{other}");
    assert_eq!(ask("DELETE", &url, &signed_in).status, 200);

    // Not without a session, nor from another site.
    assert_eq!(ask("POST", "/api/v1/lan/code", &[LAN_ORIGIN]).status, 401);
    let elsewhere = [
        ("Cookie", first.as_str()),
        ("Origin", "https://evil.example"),
    ];
    assert_eq!(ask("POST", "/api/v1/lan/code", &elsewhere).status, 403);
}

#[test]
fn this_pc_shows_the_code_and_signed_in_devices() {
    let w = lan_window();
    // Signing in is only over the network.
    let local = answer(w.handle(&request(
        "POST",
        "/api/v1/lan/sign-in",
        &[AUTH],
        r#"{"code":"123456"}"#,
    )));
    assert_eq!(local.status, 404);
    // The code is asked for with the token, and shown only in the answer.
    assert_eq!(
        answer(w.handle(&request("POST", "/api/v1/lan/code", &[], ""))).status,
        401
    );
    let code = answer(w.handle(&request("POST", "/api/v1/lan/code", &[AUTH], "")));
    assert_eq!(code.status, 200);
    let digits = body(&code)["code"].as_str().unwrap().to_owned();
    let state = w.state_json();
    assert!(!state.to_string().contains(&digits));
    assert_eq!(state["lan"]["code_open_s"], 120);
    assert_eq!(state["lan"]["here"], "pc");

    let reply = answer(w.handle_lan(
        &lan_request(
            "POST",
            "/api/v1/lan/sign-in",
            &[
                LAN_ORIGIN,
                ("User-Agent", "Mozilla/5.0 (Linux; Android 15) Chrome/131.0"),
            ],
            &format!("{{\"code\":\"{digits}\"}}"),
        ),
        PHONE.parse().unwrap(),
    ));
    assert_eq!(reply.status, 200);
    let sessions = w.state_json()["lan"]["sessions"].clone();
    assert_eq!(sessions[0]["agent"], "Chrome on Android");
    assert_eq!(sessions[0]["ip"], PHONE);
    let id = sessions[0]["id"].as_str().unwrap();
    let removed = answer(w.handle(&request(
        "DELETE",
        &format!("/api/v1/lan/sessions/{id}"),
        &[AUTH],
        "",
    )));
    assert_eq!(removed.status, 200);
    assert_eq!(w.state_json()["lan"]["sessions"], json!([]));

    // A wrong code says how many tries are left.
    answer(w.handle(&request("POST", "/api/v1/lan/code", &[AUTH], "")));
    let wrong = answer(w.handle_lan(
        &lan_request(
            "POST",
            "/api/v1/lan/sign-in",
            &[LAN_ORIGIN],
            r#"{"code":"abc"}"#,
        ),
        PHONE.parse().unwrap(),
    ));
    assert_eq!(wrong.status, 403);
    assert!(body(&wrong)["error"]
        .as_str()
        .unwrap()
        .contains("4 more tries"));
}
