//! The checks made before a request is read or answered: where it's from, and
//! what it proves to know.

use std::net::IpAddr;
use std::time::{Instant, SystemTime};

use serde_json::json;

use super::answers::{error, json_answer, ok};
use super::routes::{is_guests, path_of, SIGN_IN, TOKEN_FOR_PAGE};
use super::{Answer, Asker, Incoming, Window};
use crate::web::lan;
use crate::web::{accounts, oidc, token};

/// The header the tray and the page send the token in.
pub const TOKEN_HEADER: &str = "X-Blueteeth-Token";

/// The token header's name before the rename to Blueteeth (docs/rename.md),
/// still taken from a tray that hasn't been restarted since.
pub const OLD_TOKEN_HEADERS: [&str; 2] = ["X-RoamBT-Token", "X-Roamba-Token"];

/// The `Cookie` headers.
pub(super) fn cookies(headers: &[(String, String)]) -> Vec<&str> {
    headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("Cookie"))
        .map(|(_, v)| v.as_str())
        .collect()
}

/// The window's tokens on this PC ([`token`]).
#[derive(Clone)]
pub struct Tokens {
    /// The administrators': full control, whoever sends it.
    pub administrators: String,
    /// The one everyone signed in to this PC may read: what it opens goes by
    /// whose program sends it.
    pub everyone: String,
}

impl Tokens {
    /// `administrators` as theirs, with a new one for everyone.
    #[must_use]
    pub fn with(administrators: String) -> Self {
        Self {
            administrators,
            everyone: token::generate(),
        }
    }
}

/// Whether a `Host` header names this server.
#[must_use]
pub fn host_ok(host: Option<&str>, port: u16) -> bool {
    host.is_some_and(|host| {
        let host = host.trim();
        host == format!("127.0.0.1:{port}")
            || host.eq_ignore_ascii_case(&format!("localhost:{port}"))
    })
}

/// Whether an `Origin` header, if any, is this server.
#[must_use]
pub fn origin_ok(origin: Option<&str>, port: u16) -> bool {
    origin.is_none_or(|origin| {
        let origin = origin.trim();
        origin == format!("http://127.0.0.1:{port}")
            || origin.eq_ignore_ascii_case(&format!("http://localhost:{port}"))
    })
}

/// `Sec-Fetch-Site`, which browsers put on every request: only this
/// window's own pages (`same-origin`) and what the person typed or opened
/// (`none`). Another site's request, even one it can't read the answer of
/// (an image, a link), is refused. Programs that aren't browsers don't send
/// it.
#[must_use]
pub fn fetch_site_ok(site: Option<&str>) -> bool {
    site.is_none_or(|s| matches!(s.trim(), "same-origin" | "none"))
}

/// The HTTPS port for other devices: the window's port + 1 (47801).
#[must_use]
pub fn lan_port(port: u16) -> u16 {
    port.checked_add(1).unwrap_or(port - 1)
}

/// The window token a request has.
fn page_token(headers: &[(String, String)]) -> Option<&str> {
    header(headers, TOKEN_HEADER)
        .or_else(|| OLD_TOKEN_HEADERS.iter().find_map(|h| header(headers, h)))
}

pub(super) fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

impl Window {
    /// The checks made on a request from another device before its body
    /// is read: `Host`, `Origin` (needed for anything but `GET`), the
    /// session cookie (except to sign in) and whether it may do this. The
    /// session's id if it passes (`None` for the page's files and signing
    /// in).
    ///
    /// # Errors
    /// The answer that refuses it.
    pub fn screen_lan(&self, request: &Incoming, peer: IpAddr) -> Result<Option<String>, Answer> {
        let header = |name: &str| header(&request.headers, name);
        let origin = header("Origin");
        let reads = matches!(request.method.as_str(), "GET" | "HEAD");
        if !self.lan.host_ok(header("Host"))
            || !self.lan.origin_ok(origin)
            || (!reads && origin.is_none())
        {
            return Err(error(403, "not allowed from here"));
        }
        let path = path_of(&request.url);
        if !path.starts_with("/api/") {
            return Ok(None);
        }
        if lan::local_only(path) {
            return Err(error(403, lan::ONLY_HERE));
        }
        if path == SIGN_IN
            || path == oidc::START
            || path == oidc::BACK
            || path == accounts::SIGN_IN
            || is_guests(path)
        {
            return Ok(None);
        }
        let cookies = cookies(&request.headers);
        self.review_sessions();
        let Some(id) = self
            .lan
            .session(&cookies, peer, Instant::now(), SystemTime::now())
        else {
            return Err(json_answer(
                401,
                &json!({
                    "error": "Sign in with the code shown on the PC",
                    "sign_in": true,
                    "accounts": self.accounts(),
                }),
            ));
        };
        if !lan::lan_allowed(&request.method, path) {
            return Err(error(403, lan::ONLY_HERE));
        }
        let role = self.lan.role_of(&id, SystemTime::now());
        if !lan::role_allows(role, &request.method, path) {
            return Err(error(403, lan::role_refusal(role)));
        }
        if role != lan::Role::Admin && opens_microphone(request) {
            return Err(error(403, "Only an admin can turn a microphone on."));
        }
        Ok(Some(id))
    }

    /// The checks made before a request's body is read: `Host`, `Origin`
    /// and, for the API, the token and whether who asks may do this.
    /// `administrator` says whether it's a program of an administrator of
    /// this PC ([`crate::web::caller::Caller`]); it's asked only when it counts.
    ///
    /// # Errors
    /// The answer that refuses it.
    pub fn screen(
        &self,
        request: &Incoming,
        administrator: &dyn Fn() -> bool,
    ) -> Result<Asker, Answer> {
        let header = |name: &str| header(&request.headers, name);
        if !host_ok(header("Host"), self.port)
            || !origin_ok(header("Origin"), self.port)
            || !fetch_site_ok(header("Sec-Fetch-Site"))
        {
            return Err(error(403, "not allowed from here"));
        }
        let path = path_of(&request.url);
        if !path.starts_with("/api/") || path == TOKEN_FOR_PAGE {
            return Ok(Asker::PcLimited); // the page's files, which are no secret
        }
        let token = page_token(&request.headers);
        if token.is_some_and(|t| token::matches(t, &self.tokens.administrators)) {
            return Ok(Asker::Pc);
        }
        // Without a token always limited: a program has to have looked for
        // this window to get more.
        if token.is_some_and(|t| token::matches(t, &self.tokens.everyone)) {
            if administrator() {
                return Ok(Asker::Pc);
            }
        } else if self.shared.config().settings.advanced.tray_only {
            return Err(error(401, "open Blueteeth from the tray icon"));
        }
        if !lan::role_allows(lan::Role::Limited, &request.method, path) {
            return Err(error(403, lan::role_refusal(lan::Role::Limited)));
        }
        Ok(Asker::PcLimited)
    }

    /// What `asker` may do.
    pub(super) fn role(&self, asker: &Asker) -> lan::Role {
        match asker {
            Asker::Pc => lan::Role::Admin,
            Asker::PcLimited => lan::Role::Limited,
            Asker::Lan(id) => self.lan.role_of(id, SystemTime::now()),
        }
    }

    /// `POST /api/v1/reopen`: `{"token"}` for this window's own page (its
    /// `Origin`, checked in [`Window::screen`], must be there).
    pub(super) fn token_for_page(&self, request: &Incoming) -> Answer {
        if request.method != "POST" {
            return error(405, "method not allowed");
        }
        if header(&request.headers, "Origin").is_none() {
            return error(403, "not allowed from here");
        }
        ok(&json!({ "token": self.tokens.everyone }))
    }
}

/// Whether `request` turns the microphone of headphones on: others near them
/// can be heard then.
fn opens_microphone(request: &Incoming) -> bool {
    request.method == "PATCH"
        && serde_json::from_slice::<serde_json::Value>(&request.body)
            .is_ok_and(|patch| patch["microphone"] == true)
}
