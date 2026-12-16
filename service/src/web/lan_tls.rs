//! The HTTPS listener for other devices on the network (docs/lan-window.md,
//! option a): only while `network.lan_window` is on.
//!
//! `tiny_http`'s own TLS (`ssl-rustls`) is tied to rustls 0.20 and ring
//! 0.16, both old, so this is a small front instead: it terminates TLS with
//! rustls 0.23 and reads plain HTTP/1.1 requests itself, then hands each to
//! the same [`Window`] as the local server ([`Window::screen_lan`] before
//! the body, [`Window::handle_lan`] after). No other HTTP server.
//!
//! - [`supervise`] watches the setting once a second: binds `0.0.0.0` on
//!   the window port + 1 (47801) when it turns on, closes it when it turns
//!   off (open connections and event streams end too). Every 30 s it looks
//!   at this PC's addresses and makes a new certificate if one is new.
//! - Only private, link-local, CGNAT (100.64/10, such as Tailscale) and
//!   loopback addresses are answered; any other is closed unread.
//! - At most [`MAX_CONNECTIONS`]; a request's head must arrive within
//!   [`HEAD_TIME`] (16 KiB at most), its body within [`BODY_TIME`]; an idle
//!   connection closes after [`IDLE_TIME`]. Bodies need `Content-Length`
//!   (no chunked uploads).

// =============================================================================
// Imports
// =============================================================================

use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use log::{info, warn};
use rustls::{ServerConnection, StreamOwned};

use super::http::{stream_events, Answer, Asker, Incoming, Reply, Slot, Window, SECURITY_HEADERS};
use super::lan::Status;
use super::lan_cert;
use super::tools;

// =============================================================================
// Constants
// =============================================================================

/// Connections open at once; more are closed at once.
pub const MAX_CONNECTIONS: usize = 24;

/// Largest request head.
pub const MAX_HEAD: usize = 16 * 1024;

/// Most headers in a request.
const MAX_HEADERS: usize = 64;

/// Requests on one connection before it is closed.
const MAX_REQUESTS: usize = 1000;

/// The TLS handshake and a request's head must arrive within this.
pub const HEAD_TIME: Duration = Duration::from_secs(15);

/// A request's body must arrive within this.
pub const BODY_TIME: Duration = Duration::from_secs(30);

/// A kept-alive connection with no new request is closed after this.
pub const IDLE_TIME: Duration = Duration::from_secs(30);

/// How often a read gives up waiting to check the time and the switch.
const TICK: Duration = Duration::from_millis(500);

/// How often the setting is looked at.
const CHECK: Duration = Duration::from_secs(1);

/// How often the addresses are looked at while listening, and a failed
/// start is tried again.
const ADDRESSES: Duration = Duration::from_secs(30);

// =============================================================================
// Public API
// =============================================================================

/// Starts the thread that opens and closes the listener as
/// `network.lan_window` changes.
///
/// # Errors
/// If the thread can't be started.
pub fn supervise(window: Arc<Window>) -> io::Result<()> {
    thread::Builder::new()
        .name("window lan".into())
        .spawn(move || {
            let mut stop: Option<Arc<AtomicBool>> = None;
            let mut last_try: Option<Instant> = None;
            loop {
                let want = window.shared().config().settings.network.lan_window;
                match (&stop, want) {
                    (None, true) if last_try.is_none_or(|t| t.elapsed() >= ADDRESSES) => {
                        last_try = Some(Instant::now());
                        stop = open(&window);
                    }
                    (Some(_), true) if last_try.is_none_or(|t| t.elapsed() >= ADDRESSES) => {
                        last_try = Some(Instant::now());
                        refresh(&window);
                    }
                    (Some(flag), false) => {
                        flag.store(true, Ordering::Release);
                        stop = None;
                        last_try = None;
                        window.lan().set_status(Status::default(), None);
                        info!("window: closed to phones and tablets");
                    }
                    (None, false) => last_try = None,
                    _ => {}
                }
                thread::sleep(CHECK);
            }
        })?;
    Ok(())
}

/// Serves `listener` (already bound) until `stop` is set, with the TLS
/// settings [`Window::lan`] holds at each new connection.
///
/// # Errors
/// If the listener can't be made non-blocking or the thread started.
pub fn serve(window: Arc<Window>, listener: TcpListener, stop: Arc<AtomicBool>) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    thread::Builder::new()
        .name("window lan accept".into())
        .spawn(move || accept_loop(&window, &listener, &stop))?;
    Ok(())
}

/// Whether a connection from `ip` is answered: private, link-local, CGNAT
/// or loopback addresses.
#[must_use]
pub fn peer_ok(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_private()
                || ip.is_link_local()
                || ip.is_loopback()
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .is_some_and(|v4| peer_ok(IpAddr::V4(v4))),
    }
}

// =============================================================================
// Helpers: the listener
// =============================================================================

/// Makes or reuses the certificate and binds the port. The stop switch if
/// listening.
fn open(window: &Arc<Window>) -> Option<Arc<AtomicBool>> {
    let lan = window.lan();
    let names = lan_cert::local_names();
    let fail = |error: String| {
        warn!("window: can't open to phones and tablets: {error}");
        lan.set_status(
            Status {
                error: Some(error),
                names: names.clone(),
                ..Status::default()
            },
            None,
        );
        None
    };
    let (cert, made) = match lan_cert::obtain(lan.dir(), &names, SystemTime::now()) {
        Ok(found) => found,
        Err(e) => return fail(e.to_string()),
    };
    let tls = match cert.server_config() {
        Ok(tls) => tls,
        Err(e) => return fail(e.to_string()),
    };
    let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, lan.port()));
    let listener = match TcpListener::bind(address) {
        Ok(listener) => listener,
        Err(e) => return fail(format!("port {} is in use or refused ({e})", lan.port())),
    };
    let stop = Arc::new(AtomicBool::new(false));
    if let Err(e) = serve(window.clone(), listener, stop.clone()) {
        return fail(e.to_string());
    }
    if made {
        info!(
            "window: made a new certificate for {}",
            cert.names.join(", ")
        );
    }
    info!(
        "window: open to phones and tablets at https://<this PC>:{} (certificate {})",
        lan.port(),
        cert.fingerprint()
    );
    lan.set_status(
        Status {
            running: true,
            error: None,
            names: cert.names.clone(),
            fingerprint: Some(cert.fingerprint()),
        },
        Some(tls),
    );
    Some(stop)
}

/// Makes a new certificate if an address it doesn't name has appeared.
fn refresh(window: &Window) {
    let lan = window.lan();
    let names = lan_cert::local_names();
    let status = lan.status();
    if names.iter().all(|n| status.names.contains(n)) {
        return;
    }
    match lan_cert::obtain(lan.dir(), &names, SystemTime::now())
        .and_then(|(cert, _)| Ok((cert.server_config()?, cert)))
    {
        Ok((tls, cert)) => {
            info!(
                "window: this PC's addresses changed; new certificate {}",
                cert.fingerprint()
            );
            lan.set_status(
                Status {
                    running: true,
                    error: None,
                    names: cert.names.clone(),
                    fingerprint: Some(cert.fingerprint()),
                },
                Some(tls),
            );
        }
        Err(e) => warn!("window: can't make a certificate for the new addresses: {e}"),
    }
}

fn accept_loop(window: &Arc<Window>, listener: &TcpListener, stop: &Arc<AtomicBool>) {
    let open = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Acquire) {
        let (stream, peer) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(e) => {
                warn!("window: phones and tablets: accept failed: {e}");
                thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        if !peer_ok(peer.ip()) {
            continue; // dropped: closed unread
        }
        let Some(slot) = Slot::take(&open, MAX_CONNECTIONS) else {
            continue;
        };
        let Some(tls) = window.lan().tls() else {
            continue;
        };
        let window = window.clone();
        let stop = stop.clone();
        let spawned = thread::Builder::new()
            .name("window lan request".into())
            .spawn(move || {
                if let Err(e) = connection(&window, stream, peer.ip(), &tls, &stop) {
                    log::debug!("window: phones and tablets: {peer}: {e}");
                }
                drop(slot);
            });
        if let Err(e) = spawned {
            warn!("window: can't start a request thread: {e}");
        }
    }
}

// =============================================================================
// Helpers: one connection
// =============================================================================

/// A connection: the stream and what was read past the last request.
struct Conn<S> {
    stream: S,
    buf: Vec<u8>,
}

/// Why a request couldn't be read.
enum ReadError {
    /// The client closed, went quiet or the listener stopped: just close.
    Gone,
    /// Answer this, then close.
    Bad(u16, &'static str),
}

impl From<io::Error> for ReadError {
    fn from(_: io::Error) -> Self {
        Self::Gone
    }
}

fn connection(
    window: &Window,
    tcp: TcpStream,
    peer: IpAddr,
    tls: &Arc<rustls::ServerConfig>,
    stop: &AtomicBool,
) -> io::Result<()> {
    tcp.set_nonblocking(false)?;
    tcp.set_read_timeout(Some(TICK))?;
    tcp.set_write_timeout(Some(BODY_TIME))?;
    tcp.set_nodelay(true)?;
    let session = ServerConnection::new(tls.clone()).map_err(io::Error::other)?;
    let mut conn = Conn {
        stream: StreamOwned::new(session, tcp),
        buf: Vec::new(),
    };
    match requests(window, &mut conn, peer, stop)? {
        Some(id) => {
            // An event stream: it has the connection until it ends.
            let Some(slot) = window.stream_slot() else {
                write_answer(
                    &mut conn.stream,
                    error(503, "too many Roamba windows are open"),
                    false,
                )?;
                return close(conn);
            };
            conn.stream.sock.set_read_timeout(None)?;
            stream_events(window, Box::new(conn.stream), &Asker::Lan(id));
            drop(slot);
            Ok(())
        }
        None => close(conn),
    }
}

/// Answers requests until the connection should close; the session id if
/// the last one asked for the event stream.
fn requests<S: Read + Write>(
    window: &Window,
    conn: &mut Conn<S>,
    peer: IpAddr,
    stop: &AtomicBool,
) -> io::Result<Option<String>> {
    for n in 0..MAX_REQUESTS {
        let wait = if n == 0 { HEAD_TIME } else { IDLE_TIME };
        let mut incoming = match conn.read_head(wait, stop) {
            Ok(Some(incoming)) => incoming,
            Ok(None) | Err(ReadError::Gone) => return Ok(None),
            Err(ReadError::Bad(status, text)) => {
                write_answer(&mut conn.stream, error(status, text), false)?;
                return Ok(None);
            }
        };
        let keep = keep_alive(&incoming);
        // Screened before the body: host, origin, session, what's allowed.
        let session = match window.screen_lan(&incoming, peer) {
            Ok(session) => session,
            Err(answer) => {
                write_answer(&mut conn.stream, answer, false)?;
                return Ok(None);
            }
        };
        match conn.read_body(&mut incoming, stop) {
            Ok(()) => {}
            Err(ReadError::Gone) => return Ok(None),
            Err(ReadError::Bad(status, text)) => {
                write_answer(&mut conn.stream, error(status, text), false)?;
                return Ok(None);
            }
        }
        let reply = window.handle_lan(&incoming, peer);
        incoming.body.fill(0); // it may have held a Wi-Fi password
        match reply {
            Reply::Answer(answer) => write_answer(&mut conn.stream, answer, keep)?,
            Reply::Events => return Ok(session),
        }
        if !keep || stop.load(Ordering::Acquire) {
            break;
        }
    }
    Ok(None)
}

/// Ends the TLS session cleanly.
fn close(mut conn: Conn<StreamOwned<ServerConnection, TcpStream>>) -> io::Result<()> {
    conn.stream.conn.send_close_notify();
    conn.stream.flush()
}

impl<S: Read> Conn<S> {
    /// Reads more into the buffer, waiting until `deadline`. `Gone` at the
    /// deadline, at the end of the stream or when the listener stops.
    fn fill(&mut self, deadline: Instant, stop: &AtomicBool) -> Result<(), ReadError> {
        let mut chunk = [0u8; 4096];
        loop {
            if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                return Err(ReadError::Gone);
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(ReadError::Gone),
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    return Ok(());
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// The next request's head, or `None` if the client closed between
    /// requests.
    fn read_head(
        &mut self,
        wait: Duration,
        stop: &AtomicBool,
    ) -> Result<Option<Incoming>, ReadError> {
        let started = Instant::now();
        let mut deadline = started + wait;
        loop {
            if let Some(end) = find(&self.buf, b"\r\n\r\n") {
                let head: Vec<u8> = self.buf.drain(..end + 4).collect();
                return parse_head(&head[..end]).map(Some);
            }
            if self.buf.len() > MAX_HEAD {
                return Err(ReadError::Bad(431, "request head too large"));
            }
            let empty = self.buf.is_empty();
            match self.fill(deadline, stop) {
                Ok(()) => {
                    if empty {
                        // The request has begun: it must all arrive soon.
                        deadline = deadline.min(Instant::now() + HEAD_TIME);
                    }
                }
                Err(e) => return if empty { Ok(None) } else { Err(e) },
            }
        }
    }

    /// Reads `incoming`'s body (`Content-Length` bytes, at most the limit
    /// for its path).
    fn read_body(&mut self, incoming: &mut Incoming, stop: &AtomicBool) -> Result<(), ReadError> {
        let mut lengths = incoming
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("Content-Length"));
        let length = match (lengths.next(), lengths.next()) {
            (None, _) => 0,
            (Some((_, v)), None) => v
                .trim()
                .parse::<usize>()
                .map_err(|_| ReadError::Bad(400, "bad Content-Length"))?,
            (Some(_), Some(_)) => return Err(ReadError::Bad(400, "bad Content-Length")),
        };
        if length > tools::body_limit(&incoming.url) {
            return Err(ReadError::Bad(413, "request too large"));
        }
        let deadline = Instant::now() + BODY_TIME;
        while self.buf.len() < length {
            self.fill(deadline, stop)?;
        }
        incoming.body = self.buf.drain(..length).collect();
        Ok(())
    }
}

/// A request head (without the blank line) as an [`Incoming`] with no body.
fn parse_head(head: &[u8]) -> Result<Incoming, ReadError> {
    let bad = || ReadError::Bad(400, "bad request");
    let text = std::str::from_utf8(head).map_err(|_| bad())?;
    let mut lines = text.split("\r\n");
    let first = lines.next().ok_or_else(bad)?;
    let mut parts = first.split(' ');
    let (Some(method), Some(url), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad());
    };
    if !method.bytes().all(|b| b.is_ascii_uppercase()) || method.is_empty() || !url.starts_with('/')
    {
        return Err(bad());
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ReadError::Bad(505, "HTTP/1.1 only"));
    }
    let mut headers = Vec::new();
    for line in lines {
        if line.starts_with([' ', '\t']) {
            return Err(bad()); // folded headers are refused
        }
        let (name, value) = line.split_once(':').ok_or_else(bad)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_!#$%&'*+.^`|~".contains(&b))
        {
            return Err(bad());
        }
        if name.eq_ignore_ascii_case("Transfer-Encoding") {
            return Err(ReadError::Bad(411, "send a Content-Length"));
        }
        if name.eq_ignore_ascii_case("Expect") {
            return Err(ReadError::Bad(417, "Expect isn't supported"));
        }
        headers.push((name.to_owned(), value.trim().to_owned()));
        if headers.len() > MAX_HEADERS {
            return Err(ReadError::Bad(431, "too many headers"));
        }
    }
    // HTTP/1.0 closes after each answer.
    if version == "HTTP/1.0" {
        headers.push(("Connection".into(), "close".into()));
    }
    Ok(Incoming {
        method: method.to_owned(),
        url: url.to_owned(),
        headers,
        ..Incoming::default()
    })
}

/// Whether the connection stays open after this request.
fn keep_alive(incoming: &Incoming) -> bool {
    !incoming
        .headers
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("Connection") && v.eq_ignore_ascii_case("close"))
}

/// Sends `answer` with the security headers.
fn write_answer<W: Write>(out: &mut W, answer: Answer, keep: bool) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", answer.status, reason(answer.status));
    if let Some(kind) = answer.content_type {
        head.push_str(&format!("Content-Type: {kind}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n", answer.body.len()));
    for (name, value) in &answer.headers {
        if !value.contains(['\r', '\n']) {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    for (name, value) in SECURITY_HEADERS {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(if keep {
        "Connection: keep-alive\r\n\r\n"
    } else {
        "Connection: close\r\n\r\n"
    });
    out.write_all(head.as_bytes())?;
    out.write_all(&answer.body)?;
    out.flush()
}

fn error(status: u16, text: &str) -> Answer {
    Answer {
        status,
        content_type: Some("application/json"),
        headers: Vec::new(),
        body: serde_json::json!({ "error": text })
            .to_string()
            .into_bytes(),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        417 => "Expectation Failed",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "Status",
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)] // tests fail loudly by design
mod tests {
    use super::*;

    #[test]
    fn only_local_peers_are_answered() {
        for ok in [
            "192.168.1.5",
            "10.1.2.3",
            "172.16.0.1",
            "169.254.1.1",
            "127.0.0.1",
            "100.100.1.1",
        ] {
            assert!(peer_ok(ok.parse().unwrap()), "{ok}");
        }
        for bad in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "2001:db8::1"] {
            assert!(!peer_ok(bad.parse().unwrap()), "{bad}");
        }
        assert!(peer_ok("::ffff:192.168.1.5".parse().unwrap()));
    }

    #[test]
    fn heads_are_parsed_strictly() {
        let ok = parse_head(b"GET /api/v1/state HTTP/1.1\r\nHost: pc:47801\r\nCookie: a=b")
            .ok()
            .unwrap();
        assert_eq!(ok.method, "GET");
        assert_eq!(ok.url, "/api/v1/state");
        assert_eq!(ok.headers[0], ("Host".to_owned(), "pc:47801".to_owned()));
        assert!(keep_alive(&ok));
        let old = parse_head(b"GET / HTTP/1.0\r\nHost: pc").ok().unwrap();
        assert!(!keep_alive(&old));
        let status = |head: &[u8]| match parse_head(head) {
            Err(ReadError::Bad(s, _)) => s,
            _ => 0,
        };
        assert_eq!(status(b"GET http://x/ HTTP/1.1"), 400);
        assert_eq!(status(b"GET / HTTP/2"), 505);
        assert_eq!(status(b"GET  / HTTP/1.1"), 400);
        assert_eq!(
            status(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked"),
            411
        );
        assert_eq!(status(b"GET / HTTP/1.1\r\nA: b\r\n folded"), 400);
        assert_eq!(status(b"GET / HTTP/1.1\r\nBad Name: x"), 400);
        assert_eq!(status(b"get / HTTP/1.1"), 400);
    }

    /// One request over a new TLS connection that trusts only `cert`;
    /// the whole answer.
    fn tls_request(port: u16, cert: &lan_cert::Cert, request: &str) -> String {
        use rustls::pki_types::{CertificateDer, ServerName};
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(cert.der.clone())).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = ServerName::try_from("127.0.0.1").unwrap();
        let client = rustls::ClientConnection::new(Arc::new(config), name).unwrap();
        let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut stream = StreamOwned::new(client, tcp);
        stream.write_all(request.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn signs_in_and_answers_over_tls_on_loopback() {
        use crate::web::logs::LogRing;
        use crate::web::settings::Config;
        use crate::web::Shared;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let names = vec!["127.0.0.1".to_owned()];
        let cert = lan_cert::Cert::generate(&names, SystemTime::now()).unwrap();
        let lan = Arc::new(super::super::lan::Lan::new(None, port));
        lan.set_status(
            Status {
                running: true,
                error: None,
                names,
                fingerprint: Some(cert.fingerprint()),
            },
            Some(cert.server_config().unwrap()),
        );
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let window = Arc::new(Window::with_lan(
            Arc::new(shared),
            "0123456789abcdef0123456789abcdef".into(),
            47_800,
            lan.clone(),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        serve(window, listener, stop.clone()).unwrap();
        let host = format!("127.0.0.1:{port}");
        let origin = format!("https://{host}");

        // The page's files need nothing; the API needs a session.
        let page = tls_request(
            port,
            &cert,
            &format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
        );
        assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
        assert!(page.contains("Content-Security-Policy: default-src 'self'"));
        let state =
            format!("GET /api/v1/state HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        let refused = tls_request(port, &cert, &state);
        assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
        assert!(refused.contains("\"sign_in\":true"));
        // The window token is no credential here.
        let with_token = tls_request(port, &cert, &format!(
            "GET /api/v1/state HTTP/1.1\r\nHost: {host}\r\nX-Roamba-Token: 0123456789abcdef0123456789abcdef\r\nConnection: close\r\n\r\n"));
        assert!(with_token.starts_with("HTTP/1.1 401"), "{with_token}");
        // Another host: refused.
        let rebound = tls_request(
            port,
            &cert,
            &format!("GET / HTTP/1.1\r\nHost: evil.example:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert!(rebound.starts_with("HTTP/1.1 403"), "{rebound}");

        // Sign in with the code the PC shows.
        let (code, _) = lan.open_code(Instant::now()).unwrap();
        let body = format!("{{\"code\": \"{code}\"}}");
        let signed = tls_request(port, &cert, &format!(
            "POST /api/v1/lan/sign-in HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nUser-Agent: Mozilla/5.0 (iPhone) Safari/604.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()));
        assert!(signed.starts_with("HTTP/1.1 200 OK"), "{signed}");
        let cookie_line = signed
            .lines()
            .find(|l| l.starts_with("Set-Cookie: "))
            .unwrap();
        for flag in ["Secure", "HttpOnly", "SameSite=Strict", "Path=/"] {
            assert!(cookie_line.contains(flag), "{cookie_line}");
        }
        let cookie = cookie_line["Set-Cookie: ".len()..]
            .split(';')
            .next()
            .unwrap()
            .to_owned();

        // Two requests on one kept-alive connection, with the cookie.
        let both = tls_request(port, &cert, &format!(
            "GET /api/v1/state HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\n\r\n\
             GET /api/v1/settings HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"));
        assert_eq!(both.matches("HTTP/1.1 200 OK").count(), 2, "{both}");
        assert!(both.contains("\"here\":\"lan\""));
        assert!(!both.contains("\"sessions\""));

        // What only this PC may do is refused, before the body.
        let reset = tls_request(port, &cert, &format!(
            "POST /api/v1/settings/reset HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nCookie: {cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
        assert!(reset.starts_with("HTTP/1.1 403"), "{reset}");
        assert!(reset.contains("Only on this PC"));
        // A change without an Origin is refused.
        let no_origin = tls_request(port, &cert, &format!(
            "PATCH /api/v1/settings HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"));
        assert!(no_origin.starts_with("HTTP/1.1 403"), "{no_origin}");

        // Removed on the PC: the cookie no longer works.
        let id = lan.sessions(SystemTime::now())[0].id.clone();
        assert!(lan.remove(&id, Instant::now(), SystemTime::now()));
        let after = tls_request(port, &cert, &format!("GET /api/v1/state HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"));
        assert!(after.starts_with("HTTP/1.1 401"), "{after}");
        stop.store(true, Ordering::Release);
    }

    #[test]
    fn answers_carry_the_security_headers() {
        let mut out = Vec::new();
        let mut answer = error(403, "Only on this PC");
        answer.headers.push(("Set-Cookie", "a=b".into()));
        answer.headers.push(("X-Bad", "a\r\nInjected: 1".into()));
        write_answer(&mut out, answer, true).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 403 Forbidden\r\n"));
        assert!(text.contains("Content-Security-Policy: default-src 'self'"));
        assert!(text.contains("Set-Cookie: a=b\r\n"));
        assert!(!text.contains("Injected"));
        assert!(text.contains("Connection: keep-alive"));
        assert!(text.ends_with("{\"error\":\"Only on this PC\"}"));
    }
}
