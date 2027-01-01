//! The page's files from a folder, which only Windows checks the owner of here.

use std::net::IpAddr;

use serde_json::{json, Value};

use super::{answer, body, lan_request, lan_window, request, signed_in, AUTH, LAN_ORIGIN, PHONE};
use crate::web::http::routes::GO;

#[test]
fn the_windows_files_come_from_a_folder_on_this_pc_only() {
    let dir = std::env::temp_dir().join(format!("bt-window-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "edited").unwrap();
    std::fs::write(dir.join("app.js"), "edited").unwrap();
    std::fs::write(dir.join("other.js"), "edited").unwrap();
    let w = lan_window();
    let peer: IpAddr = PHONE.parse().unwrap();
    let page = |url: &str| answer(w.handle(&request("GET", url, &[], "")));
    let set = |folder: &str| {
        let patch = json!({"advanced": {"window_files": folder}}).to_string();
        answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], &patch))).status
    };
    let built_in = page("/").body;
    assert_eq!(set("nowhere"), 400);
    assert_eq!(page("/").body, built_in);

    assert_eq!(set(&dir.to_string_lossy()), 200);
    assert_eq!(page("/").body, b"edited");
    assert_eq!(page("/app.css").status, 404, "not there");
    assert_eq!(page("/other.js").status, 404, "none of the window's");
    std::fs::write(dir.join("app.js"), "again").unwrap();
    assert_eq!(page("/app.js").body, b"again", "read each time");
    // Another device: those built in, and it can't set it.
    let lan = |url: &str| answer(w.handle_lan(&lan_request("GET", url, &[], ""), peer));
    assert_eq!(lan("/").body, built_in);
    let cookie = signed_in(&w);
    let headers = [("Cookie", cookie.as_str()), LAN_ORIGIN];
    let off = r#"{"advanced":{"window_files":""}}"#;
    let refused = lan_request("PATCH", "/api/v1/settings", &headers, off);
    assert_eq!(answer(w.handle_lan(&refused, peer)).status, 403);

    // The way back from a page that doesn't work.
    assert_eq!(page("/?built-in").body, built_in);
    assert_eq!(page("/app.css").status, 200);
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    assert_eq!(state["service"]["window_files"]["paused"], true);
    let go = |route: &str| {
        let to = json!({ "route": route }).to_string();
        answer(w.handle(&request("POST", GO, &[AUTH], &to))).status
    };
    assert_eq!((go("/pair"), go("//evil.example")), (200, 400));
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    assert_eq!(state["service"]["go"], json!({"n": 1, "route": "/pair"}));
    assert_eq!(set(""), 200);
    let state = body(&answer(w.handle(&request(
        "GET",
        "/api/v1/state",
        &[AUTH],
        "",
    ))));
    assert_eq!(state["service"]["window_files"], Value::Null);
    std::fs::remove_dir_all(&dir).unwrap();
}
