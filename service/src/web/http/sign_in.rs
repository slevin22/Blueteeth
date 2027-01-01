//! Signing in from other devices (docs/sign-in.md): with a code, a password
//! or an OpenID Connect account, and the accounts.

use std::net::IpAddr;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use log::{info, warn};
use serde_json::{json, Value};

use super::answers::{error, ok};
use super::checks::{cookies, header};
use super::routes::{percent_decode, query_param};
use super::{Answer, Asker, Incoming, Window};
use crate::web::lan::{self, CodeCheck, SignInError};
use crate::web::standing::Account;
use crate::web::{accounts, ldap, oidc};

/// Longest sign-in code looked at (6 digits, and spaces).
pub(super) const MAX_CODE: usize = 16;

/// What an account that isn't among those who may sign in is told.
fn not_let_in(account: &str, allowed: &[String]) -> String {
    let why = if allowed.is_empty() {
        "Nobody can yet: \"Who may sign in\" is empty. Its owner can add this account"
    } else {
        "Its owner can let this account in"
    };
    format!("{account} can't open Blueteeth. {why} under Network → Access on the PC.")
}

/// A small page for the end of an account sign-in (the browser arrives
/// here from the provider): `text`, and with `session` its cookie and a
/// move on to the window. A page, not a redirect, so the browser counts
/// the next load as this site's own and sends the `SameSite=Strict`
/// cookie.
fn sign_in_page(status: u16, text: &str, session: Option<&str>) -> Answer {
    let text: String = text
        .chars()
        .map(|c| match c {
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '&' => "&amp;".to_owned(),
            '"' => "&quot;".to_owned(),
            c => c.to_string(),
        })
        .collect();
    let refresh = if session.is_some() {
        r#"<meta http-equiv="refresh" content="0;url=/">"#
    } else {
        ""
    };
    let body = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">{refresh}\
         <title>Blueteeth</title></head><body>\
         <p>{text}</p><p><a href=\"/\">Open Blueteeth</a></p></body></html>"
    );
    let mut headers = vec![("Cache-Control", "no-store".to_owned())];
    if let Some(secret) = session {
        headers.push(("Set-Cookie", lan::session_cookie(secret)));
    }
    Answer {
        status,
        content_type: Some("text/html; charset=utf-8"),
        headers,
        body: body.into_bytes(),
    }
}

/// What a sign-in over the limits is told, and the seconds to wait.
fn too_many_tries(refused: &SignInError) -> (u64, String) {
    let seconds = match refused {
        SignInError::Throttled(s) | SignInError::Paused(s) => *s,
        _ => 60,
    };
    let minutes = seconds.div_ceil(60);
    let text = format!(
        "Too many tries. Try again in {minutes} minute{}.",
        if minutes == 1 { "" } else { "s" }
    );
    (seconds, text)
}

impl Window {
    /// Signs out the devices whose account may no longer sign in, and gives
    /// the others the role it has now ([`Lan::review`]).
    pub(super) fn review_sessions(&self) {
        let access = self.shared.config().settings.access.clone();
        let computers = self.shared.computers();
        let accounts = computers.accounts_ready().then(|| computers.accounts());
        let (now, wall) = (Instant::now(), SystemTime::now());
        self.lan.review(&access, &accounts, now, wall);
    }

    /// The account sign-ins the sign-in page offers: `[{label, start}]`.
    pub(super) fn accounts(&self) -> Value {
        let access = self.shared.config().settings.access.clone();
        let mut accounts = Vec::new();
        if access.oidc.on {
            accounts.push(json!({ "label": access.oidc.label(), "start": oidc::START }));
        }
        if access.local.on || access.ldap.on {
            let label = if access.ldap.on && !access.local.on {
                access.ldap.label()
            } else {
                "Sign in with a user name".to_owned()
            };
            accounts.push(json!({ "label": label, "form": self::accounts::SIGN_IN }));
        }
        Value::Array(accounts)
    }

    /// `POST /api/v1/lan/password/sign-in` `{"user", "password"}`: a
    /// session if a local account (`accounts`) or, failing that, the LDAP
    /// directory takes them, and the user is let in.
    pub(super) fn password_sign_in(&self, request: &Incoming, peer: IpAddr) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SignIn {
            user: String,
            password: String,
        }
        let access = self.shared.config().settings.access.clone();
        if !access.local.on && !access.ldap.on {
            return error(404, "not found");
        }
        if request.method != "POST" {
            return error(405, "method not allowed");
        }
        let Ok(SignIn { user, password }) = serde_json::from_slice::<SignIn>(&request.body) else {
            return error(400, "send {\"user\": \"…\", \"password\": \"…\"}");
        };
        let password = zeroize::Zeroizing::new(password);
        let user = user.trim().to_owned();
        if !ldap::user_ok(&user) || !ldap::password_ok(&password) {
            return error(400, "Type your user name and password.");
        }
        let now = Instant::now();
        if let Err(refused) = self.lan.account_try(peer, now) {
            let (seconds, text) = too_many_tries(&refused);
            let mut answer = error(429, &text);
            answer.headers.push(("Retry-After", seconds.to_string()));
            return answer;
        }
        let wrong = || {
            self.lan.account_refused(now);
            error(403, "That user name or password isn't right.")
        };
        // A local account first: its name is taken, whatever LDAP says.
        let local = accounts::user_key(&user).and_then(|key| {
            self.shared
                .computers()
                .accounts()
                .into_iter()
                .find(|(name, _)| *name == key)
        });
        let (account, role) = if let Some((name, item)) = local.filter(|_| access.local.on) {
            if !accounts::check(Some(&item), &password) {
                return wrong();
            }
            let role = access
                .roles
                .role_for(&|list| oidc::allowed(list, &name, &[]));
            (Account::local(&name, &item), role)
        } else if access.ldap.on {
            let settings = &access.ldap;
            let name = settings.name.trim().to_owned();
            let groups =
                match ldap::sign_in(settings, &user, &password, access.roles.names_groups()) {
                    Ok(groups) => groups,
                    Err(ldap::LdapError::Wrong) => return wrong(),
                    Err(ldap::LdapError::Failed(why)) => {
                        warn!("window: can't sign {user} in with {name}: {why}");
                        return error(502, &format!("Couldn't ask {name}: {why}."));
                    }
                };
            let bind = settings.bind_name(&user);
            if !ldap::allowed(&settings.allowed, &user, &bind, &groups) {
                warn!("window: {user} signed in with {name} but isn't let in (Network → Access)");
                self.lan.account_not_let_in("ldap", &user, now);
                return error(403, &not_let_in(&user, &settings.allowed));
            }
            let role = access
                .roles
                .role_for(&|list| ldap::allowed(list, &user, &bind, &groups));
            (Account::ldap(&user, groups, &access), role)
        } else {
            // No such account: as long as a real check, so it doesn't show.
            let _ = accounts::check(None, &password);
            return wrong();
        };
        drop(password);
        let agent = header(&request.headers, "User-Agent");
        match self
            .lan
            .add_session(peer, agent, Some(account), role, now, SystemTime::now())
        {
            Some(secret) => {
                let mut answer = ok(&json!({ "signed_in": true }));
                answer
                    .headers
                    .push(("Set-Cookie", lan::session_cookie(&secret)));
                answer
            }
            None => error(500, "Couldn't make a session."),
        }
    }

    /// `/api/v1/accounts` (this PC only): the local sign-in accounts.
    /// `GET` lists them, `POST {"user", "password"}` adds one or changes
    /// its password, `DELETE /api/v1/accounts/<user>` removes one.
    pub(super) fn accounts_answer(
        &self,
        method: &str,
        path: &str,
        asker: &Asker,
    ) -> Option<Answer> {
        let rest = path.strip_prefix(accounts::API)?;
        if !rest.is_empty() && !rest.starts_with('/') {
            return None;
        }
        if *asker != Asker::Pc {
            return Some(error(403, lan::ONLY_HERE));
        }
        let computers = self.shared.computers();
        let list = |computers: &crate::computers::Computers| {
            let accounts: Vec<Value> = computers
                .accounts()
                .into_iter()
                .map(|(user, item)| json!({ "user": user, "created": item.get("created") }))
                .collect();
            json!({ "accounts": accounts })
        };
        Some(match (method, rest) {
            ("GET", "") => ok(&list(computers)),
            ("DELETE", user) if user.len() > 1 => {
                let Some(key) =
                    percent_decode(&user[1..]).and_then(|user| accounts::user_key(&user))
                else {
                    return Some(error(404, "No such account"));
                };
                if !computers.accounts().iter().any(|(name, _)| *name == key) {
                    return Some(error(404, "No such account"));
                }
                computers.set_account(&key, None);
                info!("window: the sign-in account {key} was removed");
                ok(&list(computers))
            }
            _ => error(405, "method not allowed"),
        })
    }

    /// `POST /api/v1/accounts`: adds an account or changes its password.
    pub(super) fn account_set(&self, body: &[u8]) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Set {
            user: String,
            password: String,
        }
        let Ok(Set { user, password }) = serde_json::from_slice::<Set>(body) else {
            return error(400, "send {\"user\": \"…\", \"password\": \"…\"}");
        };
        let password = zeroize::Zeroizing::new(password);
        let Some(key) = accounts::user_key(&user) else {
            return error(
                400,
                "A user name is 1 to 64 letters, digits, dots, dashes, underscores or @.",
            );
        };
        if let Some(problem) = accounts::password_problem(&password) {
            return error(400, problem);
        }
        let computers = self.shared.computers();
        if !computers.accounts_ready() {
            return error(
                503,
                "Accounts can't be kept yet: the service is still starting.",
            );
        }
        let existing = computers.accounts();
        let known = existing.iter().any(|(name, _)| *name == key);
        if !known && existing.len() >= accounts::MAX_ACCOUNTS {
            return error(409, "At most 64 accounts");
        }
        let created = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let Some(item) = accounts::make(&password, created) else {
            return error(500, "no randomness");
        };
        computers.set_account(&key, Some(item));
        info!(
            "window: the sign-in account {key} was {}",
            if known {
                "given a new password"
            } else {
                "added"
            }
        );
        ok(&json!({ "user": key, "added": !known }))
    }

    /// `GET /api/v1/lan/oidc/start`: off to the provider. Counts as a sign-in
    /// try from `peer`, and `back` takes only what this gave out, so one
    /// device can't keep the provider busy or have signing in paused.
    pub(super) fn oidc_start(&self, request: &Incoming, peer: IpAddr) -> Answer {
        let settings = self.shared.config().settings.access.oidc.clone();
        if !settings.on || request.method != "GET" {
            return error(404, "not found");
        }
        if let Err(refused) = self.lan.account_try(peer, Instant::now()) {
            let (seconds, text) = too_many_tries(&refused);
            let mut answer = sign_in_page(429, &text, None);
            answer.headers.push(("Retry-After", seconds.to_string()));
            return answer;
        }
        // Host was checked against the certificate's names (screen_lan).
        let Some(host) = header(&request.headers, "Host") else {
            return error(400, "no Host");
        };
        let redirect = format!("https://{host}{}", oidc::BACK);
        let groups = self.shared.config().settings.access.roles.names_groups();
        let started = oidc::fetch_discovery(&settings.issuer).and_then(|discovery| {
            self.oidc
                .start(&settings, discovery, &redirect, groups, Instant::now())
        });
        match started {
            Ok((url, state)) => Answer {
                status: 302,
                content_type: None,
                headers: vec![
                    ("Location", url),
                    ("Cache-Control", "no-store".into()),
                    ("Set-Cookie", oidc::state_cookie(&state)),
                ],
                body: Vec::new(),
            },
            Err(why) => {
                warn!(
                    "window: can't start a sign-in with {}: {why}",
                    settings.name
                );
                sign_in_page(
                    502,
                    &format!("Couldn't reach {}: {why}.", settings.name),
                    None,
                )
            }
        }
    }

    /// `GET /api/v1/lan/oidc/back`: the provider sent the browser back.
    pub(super) fn oidc_back(&self, request: &Incoming, peer: IpAddr) -> Answer {
        let access = self.shared.config().settings.access.clone();
        let settings = &access.oidc;
        if !settings.on || request.method != "GET" {
            return error(404, "not found");
        }
        let now = Instant::now();
        let query = |name| oidc::query_value(&request.url, name);
        if let Some(said) = query("error") {
            let said: String = said.chars().filter(|c| !c.is_control()).take(120).collect();
            return sign_in_page(403, &format!("{} said: {said}.", settings.name), None);
        }
        let state = query("state").unwrap_or_default();
        if !oidc::started_here(&cookies(&request.headers), &state) {
            return sign_in_page(
                400,
                "This sign-in wasn't started in this browser, or has expired. Start again.",
                None,
            );
        }
        let pending = self.oidc.take(&state, now);
        let (Some(pending), Some(code)) = (pending, query("code")) else {
            return sign_in_page(
                400,
                "This sign-in has expired or was used. Start again.",
                None,
            );
        };
        let now_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let answer = match oidc::exchange(&settings.client_id, &code, &pending) {
            Ok(answer) => Ok(answer),
            Err(oidc::ExchangeError::Refused(why)) => Err(why),
            Err(oidc::ExchangeError::Failed(why)) => {
                // Not the person's doing: it doesn't count as a wrong try.
                warn!("window: can't sign in with {}: {why}", settings.name);
                let text = format!("Couldn't reach {}: {why}.", settings.name);
                return sign_in_page(502, &text, None);
            }
        };
        let signed = answer
            .and_then(|answer| oidc::account_from(&answer, &settings.client_id, &pending, now_s));
        let signed = match signed {
            Ok(found) => found,
            Err(why) => {
                warn!(
                    "window: a sign-in with {} was refused: {why}",
                    settings.name
                );
                self.lan.account_refused(now);
                return sign_in_page(403, &format!("Couldn't sign in: {why}."), None);
            }
        };
        let unverified = signed.only_unverified_is_allowed(&settings.allowed);
        let oidc::SignedIn {
            account, groups, ..
        } = signed;
        if !oidc::allowed(&settings.allowed, &account, &groups) {
            warn!(
                "window: {account} signed in with {} but isn't let in (Network → Access)",
                settings.name
            );
            self.lan.account_not_let_in("oidc", &account, now);
            if unverified {
                let text = format!("Couldn't sign in: {}.", oidc::UNVERIFIED_EMAIL);
                return sign_in_page(403, &text, None);
            }
            return sign_in_page(403, &not_let_in(&account, &settings.allowed), None);
        }
        let role = access
            .roles
            .role_for(&|list| oidc::allowed(list, &account, &groups));
        let account = Account::oidc(&account, groups, &access);
        let agent = header(&request.headers, "User-Agent");
        match self
            .lan
            .add_session(peer, agent, Some(account), role, now, SystemTime::now())
        {
            Some(secret) => {
                let mut page = sign_in_page(200, "Signed in. Opening Blueteeth…", Some(&secret));
                let done = ("Set-Cookie", oidc::cleared_state_cookie());
                page.headers.push(done);
                page
            }
            None => sign_in_page(500, "Couldn't make a session.", None),
        }
    }

    /// `/api/v1/lan/…` other than signing in: the code, the signed-in
    /// devices and the addresses' QR codes (this PC, and an admin on another
    /// device), signing out (another device). `None` for other paths.
    pub(super) fn lan_answer(&self, method: &str, url: &str, asker: &Asker) -> Option<Answer> {
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let rest = path.strip_prefix("/api/v1/lan/")?;
        let now = Instant::now();
        let wall = SystemTime::now();
        // Checked before the body was read too (`screen_lan`, `screen`).
        let role = self.role(asker);
        let out = matches!(asker, Asker::Lan(_)) && rest == "sign-out";
        if role != lan::Role::Admin && !out {
            return Some(error(403, lan::role_refusal(role)));
        }
        Some(match (asker, method, rest) {
            (_, "POST", "code") => match self.lan.open_code(now) {
                Ok((code, expires_s)) => ok(&json!({ "code": code, "expires_s": expires_s })),
                Err(refused) => error(refused.status, &refused.text),
            },
            (_, "GET", "qr.svg") => {
                let svg = query_param(query, "u")
                    .and_then(percent_decode)
                    .and_then(|u| self.lan.qr_svg(&u));
                match svg {
                    Some(svg) => Answer {
                        status: 200,
                        content_type: Some("image/svg+xml"),
                        headers: Vec::new(),
                        body: svg.into_bytes(),
                    },
                    None => error(404, "not one of the addresses phones and tablets use"),
                }
            }
            (_, _, "qr.svg") => error(405, "method not allowed"),
            (_, "DELETE", "code") => {
                self.lan.cancel_code();
                ok(&json!({}))
            }
            (_, "DELETE", id) => match id.strip_prefix("sessions/") {
                Some(id) if self.lan.remove(id, now, wall) => ok(&json!({})),
                _ => error(404, "not found"),
            },
            (Asker::Lan(id), "POST", "sign-out") => {
                self.lan.remove(id, now, wall);
                let mut answer = ok(&json!({}));
                answer.headers.push(("Set-Cookie", lan::cleared_cookie()));
                answer
            }
            (_, _, "code") | (Asker::Lan(_), _, "sign-out") => error(405, "method not allowed"),
            _ => error(404, "not found"),
        })
    }

    /// `POST /api/v1/lan/sign-in` `{"code": "123456"}` from another device.
    pub(super) fn sign_in(&self, request: &Incoming, peer: IpAddr) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SignIn {
            code: String,
        }
        if request.method != "POST" {
            return error(405, "method not allowed");
        }
        let Ok(body) = serde_json::from_slice::<SignIn>(&request.body) else {
            return error(400, "send {\"code\": \"123456\"}");
        };
        if body.code.len() > MAX_CODE {
            return error(400, "The code is 6 digits");
        }
        let agent = header(&request.headers, "User-Agent");
        let mut result =
            self.lan
                .sign_in(peer, &body.code, agent, Instant::now(), SystemTime::now());
        // Not this server's: maybe one another server of the cluster shows.
        // Counted here before asking, so the limits hold meanwhile.
        if let Err(SignInError::NoCode | SignInError::Wrong(_)) = result {
            match self.code_elsewhere(&body.code) {
                CodeCheck::Right => {
                    let (now, wall) = (Instant::now(), SystemTime::now());
                    result = self.lan.sign_in_with_anothers(peer, agent, now, wall);
                }
                CodeCheck::Wrong(left) if result == Err(SignInError::NoCode) => {
                    result = Err(SignInError::Wrong(left));
                }
                CodeCheck::Wrong(_) | CodeCheck::NoneOpen => {}
            }
        }
        match result {
            Ok(secret) => {
                let mut answer = ok(&json!({ "signed_in": true }));
                answer
                    .headers
                    .push(("Set-Cookie", lan::session_cookie(&secret)));
                answer
            }
            Err(SignInError::Throttled(seconds)) => {
                let minutes = seconds.div_ceil(60);
                let mut answer = error(
                    429,
                    &format!(
                        "Too many tries from this device. Try again in {minutes} minute{}.",
                        if minutes == 1 { "" } else { "s" }
                    ),
                );
                answer.headers.push(("Retry-After", seconds.to_string()));
                answer
            }
            Err(SignInError::Paused(seconds)) => {
                let minutes = seconds.div_ceil(60);
                let mut answer = error(
                    429,
                    &format!(
                        "Too many wrong codes were tried. Signing in is paused for {minutes} \
                         minute{}; then ask the PC for a new code.",
                        if minutes == 1 { "" } else { "s" }
                    ),
                );
                answer.headers.push(("Retry-After", seconds.to_string()));
                answer
            }
            Err(SignInError::NoCode) => error(
                403,
                "No code is open. On this PC or another server of its cluster, open Blueteeth, then Network \u{2192} Access \u{2192} \u{201c}Sign in another device\u{201d}.",
            ),
            Err(SignInError::Wrong(0)) => error(
                403,
                "That code isn't right, and it can't be used any more. Ask the PC for a new one.",
            ),
            Err(SignInError::Wrong(left)) => error(
                403,
                &format!(
                    "That code isn't right. {left} more tr{} with this code.",
                    if left == 1 { "y" } else { "ies" }
                ),
            ),
        }
    }
}
