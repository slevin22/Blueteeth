//! The HTTPS listener for other devices on the network (docs/lan-window.md,
//! option a): only while `network.lan_window` is on.
//!
//! A small front: it terminates TLS with rustls 0.23 and hands the plain
//! HTTP/1.1 inside to [`super::front`], the same reader the local server
//! uses, which passes each request to the same [`Window`]
//! ([`Window::screen_lan`] before the body, [`Window::handle_lan`] after).
//!
//! - [`supervise`] watches the setting once a second: binds `0.0.0.0` on
//!   the window port + 1 (47801) when it turns on, closes it when it turns
//!   off (open connections and event streams end too). Every 30 s it looks
//!   at this PC's addresses and makes a new certificate if one is new.
//! - Only private, link-local, CGNAT (100.64/10, such as Tailscale) and
//!   loopback addresses are answered; any other is closed unread.
//! - At most [`MAX_CONNECTIONS`]; the TLS handshake and a request's head
//!   must arrive within 15 s, and the rest of [`super::front`]'s limits
//!   hold.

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

use super::front::{self, write_answer, Conn, Limits, Side, Timed, LIMITS, TICK};
use super::http::{error, stream_events, Slot, Window};
use super::lan::Status;
use super::lan_cert;

// =============================================================================
// Constants
// =============================================================================

/// Connections open at once; more are closed at once.
pub const MAX_CONNECTIONS: usize = 24;

/// How often the setting is looked at.
const CHECK: Duration = Duration::from_secs(1);

/// How often the addresses are looked at while listening, and a failed
/// start is tried again.
const ADDRESSES: Duration = Duration::from_secs(30);

// =============================================================================
// Types
// =============================================================================

/// The socket under TLS. One read through rustls takes as many from here as
/// a whole handshake or record needs, however slowly they come, so the time
/// limit [`front`] sets is kept here too.
struct Socket {
    tcp: TcpStream,
    until: Option<Instant>,
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.until.is_some_and(|until| Instant::now() >= until) {
            return Err(ErrorKind::TimedOut.into());
        }
        self.tcp.read(buf)
    }
}

impl Timed for StreamOwned<ServerConnection, Socket> {
    fn read_until(&mut self, deadline: Instant) {
        self.sock.until = Some(deadline);
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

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
                if let Err(e) = connection(&window, stream, peer.ip(), &tls, &stop, LIMITS) {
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

fn connection(
    window: &Window,
    tcp: TcpStream,
    peer: IpAddr,
    tls: &Arc<rustls::ServerConfig>,
    stop: &AtomicBool,
    limits: Limits,
) -> io::Result<()> {
    tcp.set_nonblocking(false)?;
    tcp.set_read_timeout(Some(TICK))?;
    tcp.set_write_timeout(Some(limits.body))?;
    tcp.set_nodelay(true)?;
    let session = ServerConnection::new(tls.clone()).map_err(io::Error::other)?;
    let mut conn = Conn::new(StreamOwned::new(session, Socket { tcp, until: None }));
    match front::requests(window, &mut conn, Side::Lan(peer), stop, limits)? {
        Some(asker) => {
            // An event stream: it has the connection until it ends.
            let Some(slot) = window.stream_slot() else {
                write_answer(
                    &mut conn.stream,
                    error(503, "too many Blueteeth windows are open"),
                    false,
                )?;
                return close(conn.stream);
            };
            conn.stream.sock.tcp.set_read_timeout(None)?;
            stream_events(window, Box::new(conn.stream), &asker);
            drop(slot);
            Ok(())
        }
        None => close(conn.stream),
    }
}

/// Ends the TLS session cleanly.
fn close(mut stream: StreamOwned<ServerConnection, Socket>) -> io::Result<()> {
    stream.conn.send_close_notify();
    stream.flush()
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
    fn a_handshake_that_trickles_in_is_closed_at_the_limit() {
        use crate::web::logs::LogRing;
        use crate::web::settings::Config;
        use crate::web::Shared;

        let names = vec!["127.0.0.1".to_owned()];
        let cert = lan_cert::Cert::generate(&names, SystemTime::now()).unwrap();
        let shared = Shared::new(Config::default(), None, Arc::new(LogRing::default()));
        let window = Window::new(Arc::new(shared), "token".into(), 47_800);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, peer) = listener.accept().unwrap();
        // The start of a handshake record 8 KiB long, a byte at a time, well
        // within each read's own time limit.
        let trickle = thread::spawn(move || {
            let head = [0x16, 3, 1, 0x20, 0x00, 1, 0, 0x1F, 0xFC];
            for byte in head.into_iter().chain(std::iter::repeat(0)) {
                if client.write_all(&[byte]).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        let limits = Limits {
            head: Duration::from_secs(1),
            ..LIMITS
        };
        let tls = cert.server_config().unwrap();
        let (done, closed) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let stop = AtomicBool::new(false);
            let _ = connection(&window, server, peer.ip(), &tls, &stop, limits);
            let _ = done.send(());
        });
        assert!(closed.recv_timeout(Duration::from_secs(5)).is_ok());
        trickle.join().unwrap();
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
            "GET /api/v1/state HTTP/1.1\r\nHost: {host}\r\nX-Blueteeth-Token: 0123456789abcdef0123456789abcdef\r\nConnection: close\r\n\r\n"));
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
        assert!(
            both.contains("\"sessions\""),
            "signed in with a code: an admin"
        );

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
}
