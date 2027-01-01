//! The window's small, strict HTTP/1.1 front: reads requests off a
//! connection itself and hands each to [`Window`], for both listeners. The
//! local one ([`super::http::start`], plain TCP on `127.0.0.1`) and the one
//! for other devices ([`super::lan_tls`], the same over TLS) share it, so
//! the same limits hold on both:
//!
//! - a request's head must arrive within [`Limits::head`] of its first
//!   byte (or of the connection), [`MAX_HEAD`] bytes and [`MAX_HEADERS`]
//!   headers at most; a client that trickles it is closed at the deadline;
//! - its body within [`Limits::body`], `Content-Length` only (no chunked
//!   uploads), at most [`tools::body_limit`] bytes (refused 413 before any
//!   of it is read);
//! - a kept-alive connection with no new request closes after
//!   [`Limits::idle`]; at most [`MAX_REQUESTS`] on one connection;
//! - the checks that don't need the body (host, origin, token or session)
//!   are made before it is read, so a refused request never waits for it.
//!
//! The listeners cap the connections open at once.

// =============================================================================
// Imports
// =============================================================================

use std::io::{self, ErrorKind, Read, Write};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::caller::Caller;
use super::http::{error, Answer, Asker, Incoming, Reply, Window, SECURITY_HEADERS};
use super::tools;

// =============================================================================
// Constants
// =============================================================================

/// Largest request head.
pub const MAX_HEAD: usize = 16 * 1024;

/// Most headers in a request.
pub const MAX_HEADERS: usize = 64;

/// Requests on one connection before it is closed.
pub const MAX_REQUESTS: usize = 1000;

/// How often a read gives up waiting to check the time and the switch.
pub const TICK: Duration = Duration::from_millis(500);

/// The limits both listeners use.
pub const LIMITS: Limits = Limits {
    head: Duration::from_secs(15),
    body: Duration::from_secs(30),
    idle: Duration::from_secs(30),
};

// =============================================================================
// Types
// =============================================================================

/// How long a client may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// A request's head (and, over TLS, the handshake) must arrive within
    /// this.
    pub head: Duration,
    /// A request's body must arrive within this.
    pub body: Duration,
    /// A kept-alive connection with no new request is closed after this.
    pub idle: Duration,
}

/// Which listener a connection came in on.
#[derive(Clone, Copy)]
pub enum Side<'a> {
    /// `127.0.0.1`: the window token is the credential, and whose program
    /// it is says what it may do.
    Pc(&'a Caller),
    /// Another device on the network, from this address: the session
    /// cookie is.
    Lan(IpAddr),
}

/// A stream whose reads can be given an end.
pub trait Timed {
    /// Reads from now on give up at `deadline` (`TimedOut`). A stream whose
    /// read never waits longer than its own time limit needs nothing here.
    fn read_until(&mut self, _deadline: Instant) {}
}

impl Timed for std::net::TcpStream {}

/// A connection: the stream and what was read past the last request.
pub struct Conn<S> {
    /// The stream.
    pub stream: S,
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

// =============================================================================
// Public API
// =============================================================================

impl<S> Conn<S> {
    /// A connection with nothing read yet.
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            buf: Vec::new(),
        }
    }
}

/// Answers requests on `conn` until it should close. Who is asking if the
/// last request asked for the event stream: the caller then takes a stream
/// place and runs it on the connection.
///
/// # Errors
/// If an answer can't be written.
pub fn requests<S: Read + Write + Timed>(
    window: &Window,
    conn: &mut Conn<S>,
    side: Side<'_>,
    stop: &AtomicBool,
    limits: Limits,
) -> io::Result<Option<Asker>> {
    let mut answered = 0;
    let mut first = true;
    while answered < MAX_REQUESTS {
        let wait = if std::mem::take(&mut first) {
            limits.head
        } else {
            limits.idle
        };
        let mut incoming = match conn.read_head(wait, limits.head, stop) {
            Ok(Some(incoming)) => incoming,
            Ok(None) | Err(ReadError::Gone) => return Ok(None),
            Err(ReadError::Bad(status, text)) => {
                write_answer(&mut conn.stream, error(status, text), false)?;
                return Ok(None);
            }
        };
        let keep = keep_alive(&incoming);
        // Screened before the body: host, origin, credential, what's allowed.
        let screened = match side {
            Side::Pc(caller) => window
                .screen(&incoming, &|| caller.administrator())
                .map(Some),
            Side::Lan(peer) => window
                .screen_lan(&incoming, peer)
                .map(|session| session.map(Asker::Lan)),
        };
        let asker = match screened {
            Ok(asker) => asker,
            Err(answer) => {
                write_answer(&mut conn.stream, answer, false)?;
                return Ok(None);
            }
        };
        match conn.read_body(&mut incoming, stop, limits.body) {
            Ok(()) => {}
            Err(ReadError::Gone) => return Ok(None),
            Err(ReadError::Bad(status, text)) => {
                write_answer(&mut conn.stream, error(status, text), false)?;
                return Ok(None);
            }
        }
        let reply = match side {
            Side::Pc(caller) => {
                window.handle_with(&incoming, &|| caller.administrator(), &|| caller.sid())
            }
            Side::Lan(peer) => window.handle_lan(&incoming, peer),
        };
        incoming.body.fill(0); // it may have held a Wi-Fi password
        std::hint::black_box(&mut incoming.body);
        // A guest's presses go on for as long as they play: a new connection
        // now and then would be a hiccup.
        let plays = matches!(&reply, Reply::Answer(a) if a.status == 200)
            && incoming.url == super::guests::INPUT;
        answered += usize::from(!plays);
        match reply {
            Reply::Answer(answer) => write_answer(&mut conn.stream, answer, keep)?,
            Reply::Events => return Ok(asker),
        }
        if !keep || stop.load(Ordering::Acquire) {
            break;
        }
    }
    Ok(None)
}

/// Sends `answer` with the security headers.
///
/// # Errors
/// If it can't be written.
pub fn write_answer<W: Write>(out: &mut W, answer: Answer, keep: bool) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", answer.status, reason(answer.status));
    if let Some(kind) = answer.content_type {
        head.push_str(&format!("Content-Type: {kind}\r\n"));
    }
    // "Not Modified" has no body, and says nothing of the length of one.
    if answer.status != 304 {
        head.push_str(&format!("Content-Length: {}\r\n", answer.body.len()));
    }
    for (name, value) in &answer.headers {
        if !value.contains(['\r', '\n']) {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    for (name, value) in SECURITY_HEADERS {
        // The answer's own word on caching (the page's files) goes instead.
        if !answer.headers.iter().any(|(own, _)| own == name) {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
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

// =============================================================================
// Helpers
// =============================================================================

impl<S: Read + Timed> Conn<S> {
    /// Reads more into the buffer, waiting until `deadline`. `Gone` at the
    /// deadline, at the end of the stream or when the listener stops.
    fn fill(&mut self, deadline: Instant, stop: &AtomicBool) -> Result<(), ReadError> {
        let mut chunk = [0u8; 4096];
        self.stream.read_until(deadline);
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

    /// The next request's head, or `None` if the client closed (or stayed
    /// quiet for `wait`) between requests. Once it has begun, it must all
    /// arrive within `head`.
    fn read_head(
        &mut self,
        wait: Duration,
        head: Duration,
        stop: &AtomicBool,
    ) -> Result<Option<Incoming>, ReadError> {
        let mut deadline = Instant::now() + wait;
        loop {
            if let Some(end) = find(&self.buf, b"\r\n\r\n") {
                if end > MAX_HEAD {
                    return Err(ReadError::Bad(431, "request head too large"));
                }
                let bytes: Vec<u8> = self.buf.drain(..end + 4).collect();
                return parse_head(&bytes[..end]).map(Some);
            }
            if self.buf.len() > MAX_HEAD {
                return Err(ReadError::Bad(431, "request head too large"));
            }
            let empty = self.buf.is_empty();
            match self.fill(deadline, stop) {
                Ok(()) => {
                    if empty {
                        // The request has begun: it must all arrive soon.
                        deadline = deadline.min(Instant::now() + head);
                    }
                }
                Err(e) => return if empty { Ok(None) } else { Err(e) },
            }
        }
    }

    /// Reads `incoming`'s body (`Content-Length` bytes, at most the limit
    /// for its path) within `time`.
    fn read_body(
        &mut self,
        incoming: &mut Incoming,
        stop: &AtomicBool,
        time: Duration,
    ) -> Result<(), ReadError>
    where
        S: Write,
    {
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
        let continues = incoming
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("Expect"));
        if continues && length > self.buf.len() {
            // `Expect: 100-continue` (the only one parse_head lets through).
            self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            self.stream.flush()?;
        }
        let deadline = Instant::now() + time;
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
        if name.eq_ignore_ascii_case("Expect") && !value.trim().eq_ignore_ascii_case("100-continue")
        {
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

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        304 => "Not Modified",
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
    fn a_header_cannot_mark_a_request_as_passed_on() {
        let head = b"POST /api/v1/scan HTTP/1.1\r\nHost: pc\r\nX-Blueteeth-Forwarded: 1";
        let read = parse_head(head).ok().unwrap();
        assert!(!read.passed_on);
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
        assert_eq!(status(b"POST / HTTP/1.1\r\nExpect: something"), 417);
        assert_eq!(status(b"POST / HTTP/1.1\r\nExpect: 100-continue"), 0);
        let many: String = (0..=MAX_HEADERS).map(|i| format!("\r\nX-{i}: y")).collect();
        assert_eq!(status(format!("GET / HTTP/1.1{many}").as_bytes()), 431);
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
