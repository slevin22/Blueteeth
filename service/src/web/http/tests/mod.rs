//! Tests of the window's server. Here: a window, and requests to it.

mod access;
mod connections;
mod nodes;
#[cfg(windows)]
mod page_folder;
mod sign_in;

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use serde_json::Value;

use crate::web::http::answers::Reply;
use crate::web::http::checks::TOKEN_HEADER;
use crate::web::http::{Answer, Incoming, Window};
use crate::web::lan;
use crate::web::logs::LogRing;
use crate::web::settings::Config;
use crate::web::standing::Account;
use crate::web::Shared;

pub(super) const TOKEN: &str = "0123456789abcdef0123456789abcdef";

pub(super) const PORT: u16 = 47_800;

pub(super) fn window() -> Window {
    let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
    Window::new(Arc::new(shared), TOKEN.into(), PORT)
}

pub(super) fn request(method: &str, url: &str, headers: &[(&str, &str)], body: &str) -> Incoming {
    let mut all = vec![("Host".to_owned(), format!("127.0.0.1:{PORT}"))];
    all.extend(
        headers
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned())),
    );
    Incoming {
        method: method.into(),
        url: url.into(),
        headers: all,
        body: body.as_bytes().to_vec(),
        body_too_large: false,
        passed_on: false,
    }
}

pub(super) fn answer(reply: Reply) -> Answer {
    match reply {
        Reply::Answer(answer) => answer,
        Reply::Events => panic!("expected an answer"),
    }
}

pub(super) fn body(answer: &Answer) -> Value {
    serde_json::from_slice(&answer.body).unwrap()
}

pub(super) const AUTH: (&str, &str) = (TOKEN_HEADER, TOKEN);

/// A window open to the network as `192.168.1.20:47801`.
pub(super) fn lan_window() -> Window {
    let w = window();
    w.lan.set_status(
        lan::Status {
            running: true,
            names: vec!["gaming-pc".into(), "192.168.1.20".into()],
            ..lan::Status::default()
        },
        None,
    );
    w
}

/// A request from another device to `192.168.1.20:47801`.
pub(super) fn lan_request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Incoming {
    let mut r = request(method, url, headers, body);
    r.headers[0].1 = "192.168.1.20:47801".into();
    r
}

pub(super) const PHONE: &str = "192.168.1.30";

pub(super) const LAN_ORIGIN: (&str, &str) = ("Origin", "https://192.168.1.20:47801");

/// Signs a phone in; its `Cookie` header.
pub(super) fn signed_in(w: &Window) -> String {
    let (code, _) = w.lan.open_code(Instant::now()).unwrap();
    let reply = answer(w.handle_lan(
        &lan_request(
            "POST",
            "/api/v1/lan/sign-in",
            &[LAN_ORIGIN],
            &format!("{{\"code\":\"{code}\"}}"),
        ),
        PHONE.parse().unwrap(),
    ));
    assert_eq!(reply.status, 200);
    let (_, cookie) = reply
        .headers
        .iter()
        .find(|(n, _)| *n == "Set-Cookie")
        .unwrap();
    cookie.split(';').next().unwrap().to_owned()
}

/// Signs a phone in with an account of `role`; its `Cookie` header.
pub(super) fn signed_in_as(w: &Window, role: lan::Role) -> String {
    let access = {
        let access = &mut w.shared.config().settings.access;
        access.oidc.on = true;
        access.oidc.allowed = vec!["ana".into()];
        access.roles.admins = vec!["ben".into()];
        access.roles.operators.clear();
        match role {
            lan::Role::Admin => access.roles.admins.push("ana".into()),
            lan::Role::Operator => access.roles.operators.push("ana".into()),
            _ => {}
        }
        access.clone()
    };
    let secret = w
        .lan
        .add_session(
            PHONE.parse().unwrap(),
            None,
            Some(Account::oidc("ana", Vec::new(), &access)),
            role,
            Instant::now(),
            SystemTime::now(),
        )
        .unwrap();
    let cookie = lan::session_cookie(&secret);
    cookie.split(';').next().unwrap().to_owned()
}
