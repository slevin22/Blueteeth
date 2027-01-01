//! Connections and event streams: how many at once, and for how long.

use std::collections::HashMap;
use std::hash::Hash;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use log::warn;

use super::answers::{error, SECURITY_HEADERS};
use super::checks::{lan_port, Tokens};
use super::{Asker, Window};
use crate::tunnel::keys::KeyStore;
use crate::web::caller::Caller;
use crate::web::front::{self, Conn, Limits, Side};
use crate::web::lan::{self, Lan};
use crate::web::logs::line_json;
use crate::web::{boards, Shared};

/// The window's port (the tray's default).
pub const DEFAULT_PORT: u16 = 47_800;

/// Connections for requests open at once on `127.0.0.1`.
pub const MAX_HANDLERS: usize = 32;

/// This PC's event streams open at once; more are answered 503.
pub const MAX_STREAMS: usize = 8;

/// Other devices' event streams open at once, all together: apart from
/// [`MAX_STREAMS`], so they never use up this PC's places.
pub const MAX_LAN_STREAMS: usize = 8;

/// Event streams open at once for one signed-in device: one for each of its
/// tabs, and half of all.
pub const MAX_STREAMS_PER_SESSION: usize = 4;

/// Connections open at once on `127.0.0.1`; more are answered 503.
pub const MAX_LOCAL_CONNECTIONS: usize = MAX_HANDLERS + MAX_STREAMS;

/// How often the event stream sends the state.
const STATE_INTERVAL: Duration = Duration::from_secs(1);

/// One of at most so many places, given back when dropped.
#[derive(Debug)]
pub struct Slot(Arc<AtomicUsize>);

/// At most so many places for each key (an address, a session).
#[derive(Debug, Clone)]
pub struct Places<K: Eq + Hash>(Arc<Mutex<HashMap<K, usize>>>);

/// One of a key's [`Places`], given back when dropped.
#[derive(Debug)]
pub struct Place<K: Eq + Hash> {
    places: Places<K>,
    key: K,
}

/// Opens the web server's port on `127.0.0.1`, for [`start`].
///
/// # Errors
/// If it can't be opened.
pub fn open(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", port))
}

/// Starts the web server on `listener` ([`open`]) in its own thread.
///
/// # Errors
/// If the thread can't be started.
pub fn start(shared: Arc<Shared>, tokens: Tokens, listener: TcpListener) -> io::Result<()> {
    let port = listener.local_addr()?.port();
    if let Err(e) = boards::watch(shared.clone()) {
        warn!("window: can't look for boards in boot mode: {e}");
    }
    let lan = Arc::new(Lan::new(KeyStore::default_dir(), lan_port(port)));
    let window = Arc::new(Window::with_lan(shared, tokens, port, lan));
    if let Err(e) = crate::web::lan_tls::supervise(window.clone()) {
        warn!("window: can't watch \"Open this window from other PCs, phones and tablets\": {e}");
    }
    if let Some(path) = &window.shared.config_path {
        let file = path.with_file_name(crate::upgrade::FILE);
        window.shared.upgrades().load(file);
    }
    let settings = window.shared.clone();
    let looked = window.updates.spawn(move || {
        let config = settings.config();
        let s = &config.settings;
        let url = crate::updates::address(&s.advanced.update_url, &s.general.update_channel);
        (s.general.check_updates, url.to_owned())
    });
    if let Err(e) = looked {
        warn!("window: can't look for new versions of Blueteeth: {e}");
    }
    serve_local(window, listener, front::LIMITS)
}

/// Serves `listener` (bound on `127.0.0.1`) for `window` with `limits`,
/// on its own thread, for the life of the service.
///
/// # Errors
/// If the thread can't be started.
pub fn serve_local(window: Arc<Window>, listener: TcpListener, limits: Limits) -> io::Result<()> {
    thread::Builder::new()
        .name("window".into())
        .spawn(move || {
            let open = Arc::new(AtomicUsize::new(0));
            for stream in listener.incoming() {
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(e) => {
                        warn!("window: accept failed: {e}");
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };
                let Some(slot) = Slot::take(&open, MAX_LOCAL_CONNECTIONS) else {
                    busy(stream);
                    continue;
                };
                let window = window.clone();
                let spawned =
                    thread::Builder::new()
                        .name("window request".into())
                        .spawn(move || {
                            if let Err(e) = local_connection(&window, stream, limits) {
                                log::debug!("window: {e}");
                            }
                            drop(slot);
                        });
                if let Err(e) = spawned {
                    warn!("window: can't start a request thread: {e}");
                }
            }
        })?;
    Ok(())
}

impl Slot {
    /// A place if fewer than `max` are taken.
    #[must_use]
    pub fn take(count: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let mut taken = count.load(Ordering::Acquire);
        loop {
            if taken >= max {
                return None;
            }
            match count.compare_exchange_weak(taken, taken + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Some(Self(count.clone())),
                Err(now) => taken = now,
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl<K: Eq + Hash> Default for Places<K> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(HashMap::new())))
    }
}

impl<K: Eq + Hash + Clone> Places<K> {
    /// A place for `key` if it has fewer than `max` taken.
    #[must_use]
    pub fn take(&self, key: K, max: usize) -> Option<Place<K>> {
        let mut taken = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let count = taken.get(&key).copied().unwrap_or(0);
        if count >= max {
            return None;
        }
        taken.insert(key.clone(), count + 1);
        drop(taken);
        Some(Place {
            places: self.clone(),
            key,
        })
    }
}

impl<K: Eq + Hash> Drop for Place<K> {
    fn drop(&mut self) {
        let mut taken = self.places.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = taken.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                taken.remove(&self.key);
            }
        }
    }
}

/// One server-sent event. Each line of `data` gets its own `data:` field.
#[must_use]
pub fn sse_frame(event: &str, data: &str) -> String {
    let mut frame = format!("event: {event}\n");
    for line in data.split('\n') {
        frame.push_str("data: ");
        frame.push_str(line.trim_end_matches('\r'));
        frame.push('\n');
    }
    frame.push('\n');
    frame
}

/// The HTTP head that starts an event stream.
#[must_use]
pub fn sse_head() -> String {
    let mut head = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n");
    for (name, value) in SECURITY_HEADERS {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    head
}

/// Answers a connection over the cap 503 and closes it.
pub(super) fn busy(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    // Take what's there of the request, so closing doesn't reset the answer.
    let _ = stream.read(&mut [0u8; 4096]);
    let busy = error(503, "the Blueteeth window is busy; try again");
    let _ = front::write_answer(&mut stream, busy, false);
    let _ = stream.shutdown(Shutdown::Write);
}

/// Answers the requests on one local connection, and runs the event
/// stream if the last asked for it.
fn local_connection(window: &Window, stream: TcpStream, limits: Limits) -> io::Result<()> {
    static NEVER: AtomicBool = AtomicBool::new(false);
    stream.set_read_timeout(Some(front::TICK.min(limits.head)))?;
    stream.set_write_timeout(Some(limits.body))?;
    stream.set_nodelay(true)?;
    let caller = Caller::of(&stream);
    let mut conn = Conn::new(stream);
    let Some(asker) = front::requests(window, &mut conn, Side::Pc(&caller), &NEVER, limits)? else {
        return Ok(());
    };
    // One who is no longer an administrator: the stream ends, and the page
    // asks for the next as who it is now.
    let was = asker == Asker::Pc && caller.administrator();
    let still = || !was || caller.administrator();
    let Some(slot) = window.stream_slot() else {
        let full = error(503, "too many Blueteeth windows are open");
        return front::write_answer(&mut conn.stream, full, false);
    };
    conn.stream.set_read_timeout(None)?;
    stream_events(window, Box::new(conn.stream), &asker, &still);
    drop(slot);
    Ok(())
}

/// Sent on the event stream in place of a state that is as the last one was.
const SAME_STATE: &str = ":same\n\n";

/// Sends the state about once a second and, to an admin, each new log line,
/// until the client goes away, `still` says no or, for another device, its
/// session ends or the window is closed to the network.
pub(crate) fn stream_events(
    window: &Window,
    mut out: Box<dyn Write + Send>,
    asker: &Asker,
    still: &dyn Fn() -> bool,
) {
    let send = |out: &mut Box<dyn Write + Send>, text: &str| {
        out.write_all(text.as_bytes()).and_then(|()| out.flush())
    };
    if send(&mut out, &sse_head()).is_err() || send(&mut out, "retry: 2000\n\n").is_err() {
        return;
    }
    let logs = window.shared.logs.clone();
    let mut seq = logs.last_seq();
    let mut next_state = Instant::now();
    // The state as last sent: an unchanged one goes as a short comment (the
    // page then knows it's as it was, and that the stream is alive).
    let mut sent = String::new();
    loop {
        if let Asker::Lan(id) = asker {
            window.review_sessions();
            if !window.lan.alive(id, SystemTime::now()) || !window.lan.status().running {
                return;
            }
        }
        if !still() {
            return;
        }
        if Instant::now() >= next_state {
            let state = window.recent_state_for(asker).to_string();
            let frame = if state == sent {
                SAME_STATE.to_owned()
            } else {
                sse_frame("state", &state)
            };
            if send(&mut out, &frame).is_err() {
                return;
            }
            sent = state;
            next_state = Instant::now() + STATE_INTERVAL;
        }
        let lines = logs.wait_after(seq, next_state.saturating_duration_since(Instant::now()));
        if lines.is_empty() {
            continue;
        }
        if let Some(last) = lines.last() {
            seq = last.seq;
        }
        if window.role(asker) != lan::Role::Admin {
            continue;
        }
        let frames: String = {
            let config = window.shared.config();
            lines
                .iter()
                .map(|l| sse_frame("log", &line_json(l, &config).to_string()))
                .collect()
        };
        if send(&mut out, &frames).is_err() {
            return;
        }
    }
}

impl Window {
    /// A place for one more event stream of this PC's, if fewer than
    /// [`MAX_STREAMS`] are open.
    #[must_use]
    pub fn stream_slot(&self) -> Option<Slot> {
        Slot::take(&self.streams, MAX_STREAMS)
    }

    /// A place for one more event stream of the signed-in device `session`,
    /// if it has fewer than [`MAX_STREAMS_PER_SESSION`] and other devices
    /// together fewer than [`MAX_LAN_STREAMS`].
    #[must_use]
    pub fn lan_stream_slot(&self, session: &str) -> Option<(Place<String>, Slot)> {
        let own = self
            .session_streams
            .take(session.to_owned(), MAX_STREAMS_PER_SESSION)?;
        Some((own, Slot::take(&self.lan_streams, MAX_LAN_STREAMS)?))
    }
}
