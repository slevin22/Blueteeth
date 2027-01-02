//! Making answers, and reading the bodies of requests.

use serde_json::{json, Value};

use super::checks::header;
use super::Answer;
use crate::web::assets;
use crate::web::pairing::Refused;

const JSON: &str = "application/json";

/// Sent with every response.
pub const SECURITY_HEADERS: &[(&str, &str)] = &[
    (
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("Cache-Control", "no-store"),
];

/// What to do with a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Send this.
    Answer(Answer),
    /// Start a server-sent event stream.
    Events,
}

/// One of the page's files, or "you have it" (304) to a browser that holds
/// this build's. `no-cache`: kept, but asked about each time, so a new
/// version of the service is never shown with an old page. They hold no
/// data, so keeping them tells nobody anything.
pub(super) fn asset_answer(asset: &assets::Asset, headers: &[(String, String)]) -> Answer {
    let tag = assets::tag();
    let has = header(headers, "If-None-Match")
        .is_some_and(|held| held.split(',').any(|one| one.trim() == tag));
    Answer {
        status: if has { 304 } else { 200 },
        content_type: Some(asset.content_type),
        headers: vec![
            ("ETag", tag.to_owned()),
            ("Cache-Control", "no-cache".into()),
        ],
        body: if has {
            Vec::new()
        } else {
            asset.body.as_bytes().to_vec()
        },
    }
}

impl Reply {
    /// This reply if it is one of the page's files or a refusal; else 401
    /// (for a request from another device without a session).
    pub(super) fn only_files(self) -> Self {
        match self {
            Self::Answer(answer) if answer.status != 200 || answer.content_type != Some(JSON) => {
                Self::Answer(answer)
            }
            _ => Self::Answer(error(401, "Sign in with the code shown on the PC")),
        }
    }
}

/// 200 with `value`.
pub(crate) fn ok(value: &Value) -> Answer {
    json_answer(200, value)
}

/// A refusal: `{"error": text}`.
pub(crate) fn error(status: u16, text: &str) -> Answer {
    json_answer(status, &json!({ "error": text }))
}

/// The software nodes' logs can't be found: why goes in the log, as it names
/// a file.
pub(crate) fn no_node_logs(why: &crate::tunnel::child::ChildError) -> Answer {
    log::warn!("window: the software nodes' logs: {why}");
    error(
        500,
        "the list of software nodes can't be read; the log says why",
    )
}

/// `status` with `value`.
pub(crate) fn json_answer(status: u16, value: &Value) -> Answer {
    Answer {
        status,
        content_type: Some(JSON),
        headers: Vec::new(),
        body: value.to_string().into_bytes(),
    }
}

/// A JSON body that may be left out (empty means the defaults).
pub(super) fn optional_body<T: serde::de::DeserializeOwned + Default>(
    body: &[u8],
) -> Result<T, ()> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|_| ())
}

/// A pairing or node answer: `status` with the value, or the refusal.
pub(crate) fn refusable(result: Result<Value, Refused>, status: u16) -> Answer {
    match result {
        Ok(value) => json_answer(status, &value),
        Err(refused) => error(refused.status, &refused.text),
    }
}

pub(super) fn parse_body(body: &[u8]) -> Result<Value, Answer> {
    serde_json::from_slice(body).map_err(|e| error(400, &format!("not valid JSON: {e}")))
}

/// The fields a patch names, for the log, such as `general.theme`.
pub(super) fn keys(patch: &Value) -> String {
    let mut names = Vec::new();
    if let Some(fields) = patch.as_object() {
        for (key, value) in fields {
            match value.as_object() {
                Some(inner) => names.extend(inner.keys().map(|k| format!("{key}.{k}"))),
                None => names.push(key.clone()),
            }
        }
    }
    names.join(", ")
}
