//! Files, event streams and connections, and their limits.

use std::io;
use std::io::{BufRead, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{
    answer, body, lan_request, lan_window, request, signed_in, window, AUTH, LAN_ORIGIN, PHONE,
    TOKEN,
};
use crate::web::front::{self, Limits};
use crate::web::http::answers::{asset_answer, error, ok, Reply};
use crate::web::http::checks::{Tokens, TOKEN_HEADER};
use crate::web::http::routes::{changes_state, GO};
use crate::web::http::serve::{
    serve_local, sse_frame, sse_head, start, Slot, MAX_LAN_STREAMS, MAX_LOCAL_CONNECTIONS,
    MAX_STREAMS, MAX_STREAMS_PER_SESSION,
};
use crate::web::http::{Asker, Window, MAX_BODY};
use crate::web::logs::LogRing;
use crate::web::settings::Config;
use crate::web::{assets, Shared};

#[test]
fn a_browser_that_holds_the_pages_files_isnt_sent_them_again() {
    let asset = assets::find("/app.js").unwrap();
    let first = asset_answer(asset, &[]);
    assert_eq!(first.status, 200);
    assert!(!first.body.is_empty());
    assert!(first
        .headers
        .contains(&("Cache-Control", "no-cache".into())));
    let held = vec![("if-none-match".to_owned(), assets::tag().to_owned())];
    let again = asset_answer(asset, &held);
    assert_eq!((again.status, again.body.len()), (304, 0));
    let other = vec![("If-None-Match".to_owned(), "\"0000\"".to_owned())];
    assert_eq!(asset_answer(asset, &other).status, 200);
}

#[test]
fn only_what_may_change_the_state_has_it_built_again() {
    let fine = Reply::Answer(ok(&json!({})));
    let refused = Reply::Answer(error(409, "no"));
    assert!(changes_state("PATCH", "/api/v1/settings", &fine));
    assert!(changes_state("POST", "/api/v1/rooms", &fine));
    assert!(!changes_state("GET", "/api/v1/state", &fine));
    assert!(!changes_state("PATCH", "/api/v1/settings", &refused));
    assert!(!changes_state("POST", "/api/v1/programs", &fine));
    assert!(!changes_state(
        "POST",
        "/api/v1/devices/AA:BB:CC:DD:EE:FF/buttons",
        &fine
    ));
}

#[test]
fn a_stream_shows_what_a_request_changed_at_once() {
    let w = window();
    let slots = |w: &Window| w.recent_state_for(&Asker::Pc)["players"]["slots"].clone();
    assert_eq!(slots(&w), 4);
    let body = r#"{"players": {"slots": 8}}"#;
    let set = answer(w.handle(&request("PATCH", "/api/v1/settings", &[AUTH], body)));
    assert_eq!(set.status, 200);
    assert_eq!(slots(&w), 8);
}

/// Windows only: the folder is made here, and there its permissions are
/// this administrator's.
#[cfg(windows)]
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

#[test]
fn places_are_limited_and_given_back() {
    let count = Arc::new(AtomicUsize::new(0));
    let taken: Vec<Slot> = (0..3).map(|_| Slot::take(&count, 3).unwrap()).collect();
    assert!(Slot::take(&count, 3).is_none(), "full");
    drop(taken);
    assert_eq!(count.load(Ordering::Acquire), 0);
    let w = window();
    let streams: Vec<Slot> = (0..MAX_STREAMS).map(|_| w.stream_slot().unwrap()).collect();
    assert!(w.stream_slot().is_none());
    drop(streams);
    assert!(w.stream_slot().is_some());
}

#[test]
fn other_devices_never_take_this_pcs_streams() {
    let w = window();
    // One device has its share only.
    let first: Vec<_> = (0..MAX_STREAMS_PER_SESSION)
        .map(|_| w.lan_stream_slot("phone").unwrap())
        .collect();
    assert!(w.lan_stream_slot("phone").is_none());
    // Many devices fill their own pool, not the PC's.
    let others: Vec<_> = (0..MAX_LAN_STREAMS)
        .filter_map(|n| w.lan_stream_slot(&format!("d{n}")))
        .collect();
    assert_eq!(first.len() + others.len(), MAX_LAN_STREAMS);
    assert!(w.lan_stream_slot("late").is_none());
    let pc: Vec<Slot> = (0..MAX_STREAMS).map(|_| w.stream_slot().unwrap()).collect();
    drop((first, others, pc));
    assert!(w.lan_stream_slot("phone").is_some());
}

#[test]
fn event_frames() {
    assert_eq!(
        sse_frame("state", "{\"a\":1}"),
        "event: state\ndata: {\"a\":1}\n\n"
    );
    assert_eq!(sse_frame("log", "a\nb"), "event: log\ndata: a\ndata: b\n\n");
    let head = sse_head();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(head.contains("Content-Type: text/event-stream\r\n"));
    assert!(head.contains("Cache-Control: no-store\r\n"));
    assert!(head.ends_with("\r\n\r\n"));
}

/// The real server on a spare port, over a socket.
#[test]
fn the_server_answers_over_http() {
    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let logs = Arc::new(LogRing::default());
    let shared = Arc::new(Shared::new(Config::default(), None, logs.clone()));
    start(shared, Tokens::with(TOKEN.into()), port).unwrap();

    let get = |path: &str, extra: &str| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Connection: close\r\n\r\n"
        )
        .unwrap();
        stream
    };
    let mut text = String::new();
    get("/", "").read_to_string(&mut text).unwrap();
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.contains("Content-Security-Policy: default-src 'self'"));
    assert!(text.contains("<!doctype html>"));

    let stream = get("/api/v1/events", &format!("{TOKEN_HEADER}: {TOKEN}\r\n"));
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = io::BufReader::new(stream);
    let mut seen = String::new();
    let mut line = String::new();
    while !seen.contains("event: state") {
        line.clear();
        assert!(
            reader.read_line(&mut line).unwrap() > 0,
            "stream ended: {seen}"
        );
        seen.push_str(&line);
    }
    assert!(seen.contains("text/event-stream"));
    logs.push("info", "hello from the test".into());
    while !seen.contains("hello from the test") {
        line.clear();
        assert!(
            reader.read_line(&mut line).unwrap() > 0,
            "stream ended: {seen}"
        );
        seen.push_str(&line);
    }
    assert!(seen.contains("event: log"));
    drop(reader);

    // No token: refused at once, without waiting for the body.
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "PATCH /api/v1/settings HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Length: 60000\r\n\r\n{{"
    )
    .unwrap();
    let mut head = [0u8; 12];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(&head, b"HTTP/1.1 401");
    drop(stream);

    // A body too big to skip doesn't take the service down.
    let mut huge = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        huge,
        "POST /api/v1/scan HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Length: 99999999999999\r\n\r\nxx"
    )
    .unwrap();
    let mut text = String::new();
    get("/", "").read_to_string(&mut text).unwrap();
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    drop(huge);

    // Event streams are limited. The first stream's place is given
    // back once a write to it fails (a state frame each second), so
    // keep trying until all are taken.
    let auth = format!("{TOKEN_HEADER}: {TOKEN}\r\n");
    let mut open: Vec<TcpStream> = Vec::new();
    for _ in 0..100 {
        if open.len() == MAX_STREAMS {
            break;
        }
        let stream = get("/api/v1/events", &auth);
        let mut first = [0u8; 12];
        if (&stream).read_exact(&mut first).is_ok() && &first == b"HTTP/1.1 200" {
            open.push(stream);
        } else {
            thread::sleep(Duration::from_millis(100));
        }
    }
    assert_eq!(open.len(), MAX_STREAMS);
    let mut text = String::new();
    get("/api/v1/events", &auth)
        .read_to_string(&mut text)
        .unwrap();
    assert!(text.starts_with("HTTP/1.1 503"), "{text}");
    drop(open);
}

/// The local server with short limits, on a spare port.
fn limited_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let logs = Arc::new(LogRing::default());
    let shared = Arc::new(Shared::new(Config::default(), None, logs));
    let window = Arc::new(Window::new(shared, TOKEN.into(), port));
    let limits = Limits {
        head: Duration::from_millis(1200),
        body: Duration::from_millis(1200),
        idle: Duration::from_millis(1200),
    };
    serve_local(window, listener, limits).unwrap();
    port
}

/// Reads until the server closes (or 10 s pass); what it sent.
fn until_closed(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut out = Vec::new();
    let _ = stream.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn a_trickled_request_is_closed_at_its_deadline() {
    let port = limited_server();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let started = Instant::now();
    // A byte every 200 ms: the head is never finished.
    let head = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Slow: ");
    let mut closed = false;
    for byte in head.bytes().chain(std::iter::repeat(b'a')).take(100) {
        if stream.write_all(&[byte]).is_err() {
            closed = true;
            break;
        }
        thread::sleep(Duration::from_millis(200));
        if started.elapsed() > Duration::from_secs(4) {
            break;
        }
    }
    // Closed without an answer, soon after the 1.2 s deadline.
    let rest = until_closed(&mut stream);
    assert!(closed || rest.is_empty(), "{rest}");
    assert!(started.elapsed() < Duration::from_secs(8));

    // A connection that never sends anything closes too.
    let mut quiet = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let started = Instant::now();
    assert_eq!(until_closed(&mut quiet), "");
    assert!(started.elapsed() < Duration::from_secs(5));

    // So does a body that stops coming.
    let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        slow,
        "PATCH /api/v1/settings HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         {TOKEN_HEADER}: {TOKEN}\r\nContent-Length: 50\r\n\r\n{{"
    )
    .unwrap();
    let started = Instant::now();
    assert_eq!(until_closed(&mut slow), "");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_local_server_keeps_its_limits() {
    let port = limited_server();
    let send = |text: &str| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(text.as_bytes()).unwrap();
        until_closed(&mut stream)
    };
    let host = format!("Host: 127.0.0.1:{port}\r\n");
    // A head over 16 KiB.
    let big = send(&format!(
        "GET / HTTP/1.1\r\n{host}X-Big: {}\r\n\r\n",
        "a".repeat(front::MAX_HEAD + 10)
    ));
    assert!(big.starts_with("HTTP/1.1 431"), "{big}");
    // Too many headers.
    let many: String = (0..=front::MAX_HEADERS)
        .map(|i| format!("X-{i}: y\r\n"))
        .collect();
    let many = send(&format!("GET / HTTP/1.1\r\n{host}{many}\r\n"));
    assert!(many.starts_with("HTTP/1.1 431"), "{many}");
    // A body over the limit: refused before it is sent.
    let large = send(&format!(
        "PATCH /api/v1/settings HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\
         Content-Length: {}\r\n\r\n",
        MAX_BODY + 1
    ));
    assert!(large.starts_with("HTTP/1.1 413"), "{large}");
    // Chunked bodies: a Content-Length is needed.
    let chunked = send(&format!(
        "POST /api/v1/scan HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\
         Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
    ));
    assert!(chunked.starts_with("HTTP/1.1 411"), "{chunked}");
    // The token and host are still checked, before the body.
    let stranger = send(&format!("GET /api/v1/state HTTP/1.1\r\n{host}\r\n"));
    assert!(stranger.starts_with("HTTP/1.1 401"), "{stranger}");
    let rebound = send("GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n");
    assert!(rebound.starts_with("HTTP/1.1 403"), "{rebound}");
    // Expect: 100-continue gets its go-ahead, then the answer.
    let body = r#"{"general":{"theme":"light"}}"#;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "PATCH /api/v1/settings HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\
         Expect: 100-continue\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    let mut first = [0u8; 25];
    stream.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(body.as_bytes()).unwrap();
    let answer = until_closed(&mut stream);
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    // A kept-alive connection answers twice, then closes when idle.
    let mut kept = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        kept,
        "GET /api/v1/status HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\r\n\
         GET /api/v1/status HTTP/1.1\r\n{host}{TOKEN_HEADER}: {TOKEN}\r\n\r\n"
    )
    .unwrap();
    let started = Instant::now();
    let both = until_closed(&mut kept);
    assert_eq!(both.matches("HTTP/1.1 200 OK").count(), 2, "{both}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn connections_over_the_cap_are_answered_busy() {
    let port = limited_server();
    // Fill every place with connections that send nothing yet.
    let held: Vec<TcpStream> = (0..MAX_LOCAL_CONNECTIONS)
        .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
        .collect();
    thread::sleep(Duration::from_millis(200));
    let mut extra = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        extra,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let busy = until_closed(&mut extra);
    assert!(busy.starts_with("HTTP/1.1 503"), "{busy}");
    assert!(busy.contains("busy"));
    drop(held);
    // Their places come back once they close (or time out).
    let mut later = String::new();
    for _ in 0..50 {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            stream,
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        later = until_closed(&mut stream);
        if later.starts_with("HTTP/1.1 200") {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(later.starts_with("HTTP/1.1 200"), "{later}");
}
