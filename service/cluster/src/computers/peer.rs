//! Main's link to one joined computer: main plays a node to it
//! (docs/multi-computer.md, protocol/tunnel.md §19).
//!
//! One thread per joined computer connects to its node listener with
//! [`net::connect_as_node`], this computer's id as the serial and the link
//! key from joining, and reconnects with backoff (1 s, doubling to 15 s)
//! whenever the link drops. While connected it:
//!
//! - answers the joined computer's `PING` with `PONG` (the fence, then its
//!   clock checks), and its `SYNC` with `HELLO` and a `DEV_CONNECTED` for
//!   every device routed there ([`Computers::snapshot`]);
//! - sends the device stream the node threads route to it ([`Out::Frame`]),
//!   from the first `SYNC` on, skipping what that `SYNC` already covered;
//! - sends its own `PING` every second, for the round trip the window
//!   shows (the service answers a node's `PING`);
//! - gives everything else it receives to [`Computers::output_of_joined`], which
//!   forwards outputs for routed devices to their node and refuses the
//!   rest with `ERROR`, as a node does.
//!
//! A link that brings nothing for 5 s is closed, as a node's is.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, warn};

use super::{Computers, LinkState, Out, COMPUTER_FIRMWARE};
use crate::tunnel::link::{LinkReader, LinkWriter};
use crate::tunnel::message::{Hello, Message, PROTOCOL_VERSION};
use crate::tunnel::net::{self, NetError, NodeKey};

// =============================================================================
// Constants
// =============================================================================

const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(15);
/// How often the thread looks up from its queue (stop, away, pings).
const TICK: Duration = Duration::from_millis(250);
/// How often main checks the round trip.
const PING_INTERVAL: Duration = Duration::from_secs(1);
/// How often the share digest is sent on a link (clusters), to repair
/// anything missed.
const DIGEST_INTERVAL: Duration = Duration::from_secs(60);
/// A link that brings nothing for this long is closed.
const SILENCE: Duration = Duration::from_secs(5);
/// The largest payload main takes, as a node says it in `HELLO`.
const MAX_PAYLOAD: u16 = 2048;

/// `ERROR` codes (§4.3).
const UNKNOWN_TYPE: u8 = 1;

// =============================================================================
// Helpers
// =============================================================================

#[allow(clippy::cast_possible_truncation)] // a cookie: wraps by design
fn micros_since(start: Instant) -> u32 {
    start.elapsed().as_micros() as u32
}

/// Waits `how_long` (or until stopped), dropping what the node threads
/// send meanwhile and noting when the computer becomes away. Returns
/// whether to go on.
fn idle(
    hub: &Computers,
    id: &str,
    rx: &Receiver<Out>,
    stop: &AtomicBool,
    how_long: Duration,
) -> bool {
    let until = Instant::now() + how_long;
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        hub.check_away(id, now);
        if now >= until {
            return true;
        }
        match rx.recv_timeout(TICK.min(until - now)) {
            Ok(Out::Stop) | Err(RecvTimeoutError::Disconnected) => return false,
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Whether a failed connect means the joined computer turned this one
/// away (it closes the connection after a hello it has no key for).
fn turned_away(error: &NetError) -> bool {
    matches!(
        error,
        NetError::Io(e) if matches!(
            e.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        )
    )
}

// =============================================================================
// The thread
// =============================================================================

/// Connects to the first of `order` that answers (each name looked up when
/// it's tried), with where that was. A computer that answers and turns the
/// link away is the right one: no further addresses are tried.
fn connect(
    id: &str,
    order: &[String],
    serial: &str,
    key: &NodeKey,
) -> Result<(SocketAddr, (LinkReader, LinkWriter, TcpStream)), NetError> {
    let mut last = NetError::Io(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "no address to try",
    ));
    for text in order {
        let addresses = match text.to_socket_addrs() {
            Ok(a) => a,
            Err(e) => {
                debug!("computers: {id}: {text} isn't found: {e}");
                last = NetError::Io(e);
                continue;
            }
        };
        let mut addresses: Vec<SocketAddr> = addresses.collect();
        addresses.sort_by_key(|a| !a.is_ipv4()); // the LAN is IPv4 first
        for address in addresses.into_iter().take(3) {
            match net::connect_as_node(address, serial, key) {
                Ok(link) => return Ok((address, link)),
                Err(e) if turned_away(&e) => return Err(e),
                Err(e) => {
                    debug!("computers: {id}: no answer at {text} ({address}): {e}");
                    last = e;
                }
            }
        }
    }
    Err(last)
}

/// Runs the link to the joined computer `id` until it's removed.
pub(crate) fn run(
    hub: &Arc<Computers>,
    id: &str,
    rx: &Receiver<Out>,
    tx: &Sender<Out>,
    stop: &AtomicBool,
) {
    let mut backoff = FIRST_BACKOFF;
    let mut generation = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let Some(dial) = hub.dial(id) else {
            return; // removed
        };
        let serial = dial.serial;
        let Some(key) = dial.key else {
            warn!("computers: no link key for {id}; remove it and add it again");
            if !idle(hub, id, rx, stop, MAX_BACKOFF) {
                return;
            }
            continue;
        };
        match connect(
            id,
            &super::dial_order(dial.last, dial.host.as_deref(), &dial.name),
            &serial,
            &key,
        ) {
            Ok((address, (reader, writer, stream))) => {
                hub.reached_at(id, address);
                generation += 1;
                // A new connection: its share messages start afresh.
                hub.forget_link(id, true);
                backoff = FIRST_BACKOFF;
                debug!("computers: connected to {id} at {address}");
                let result = session(hub, id, generation, (reader, writer), rx, tx, stop);
                let _ = stream.shutdown(Shutdown::Both);
                if let Err(e) = result {
                    debug!("computers: link to {id}: {e}");
                }
                hub.set_state(id, LinkState::Connecting);
            }
            Err(e) => {
                debug!("computers: can't reach {id}: {e}");
                hub.set_state(
                    id,
                    if turned_away(&e) {
                        LinkState::Refused
                    } else {
                        LinkState::Connecting
                    },
                );
            }
        }
        if !idle(hub, id, rx, stop, backoff) {
            return;
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// One connection, until it drops or the computer is removed.
fn session(
    hub: &Arc<Computers>,
    id: &str,
    generation: u64,
    (reader, mut writer): (LinkReader, LinkWriter),
    rx: &Receiver<Out>,
    tx: &Sender<Out>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let start = Instant::now();
    let done = Arc::new(AtomicBool::new(false));
    let reading = {
        let (hub, id, tx, done) = (hub.clone(), id.to_owned(), tx.clone(), done.clone());
        thread::Builder::new()
            .name(format!("computer {id} reader"))
            .spawn(move || read(&hub, &id, generation, reader, &tx, &done, start))
            .map_err(|e| e.to_string())?
    };
    let result = write(hub, id, generation, &mut writer, rx, stop, start);
    done.store(true, Ordering::Relaxed);
    drop(writer);
    let _ = reading.join();
    result
}

/// Sends what the queue holds, from the first `SYNC` on.
fn write(
    hub: &Computers,
    id: &str,
    generation: u64,
    writer: &mut LinkWriter,
    rx: &Receiver<Out>,
    stop: &AtomicBool,
    start: Instant,
) -> Result<(), String> {
    let mut synced: Option<u64> = None;
    let mut next_ping = Instant::now() + PING_INTERVAL;
    // The share digest goes when synced, then every minute (clusters).
    let mut next_digest: Option<Instant> = None;
    let mut shares: VecDeque<Message> = VecDeque::new();
    let send = |writer: &mut LinkWriter, message: &Message| {
        writer.send(message).map_err(|e| e.to_string())
    };
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let now = Instant::now();
        hub.check_away(id, now);
        if now >= next_ping {
            send(
                writer,
                &Message::Ping {
                    cookie: micros_since(start),
                },
            )?;
            next_ping = now + PING_INTERVAL;
        }
        // Not between the parts of a message that is still going out.
        if shares.is_empty() && next_digest.is_some_and(|at| now >= at) {
            if !hub.link_paused(id) {
                for part in hub.sharing().greeting(id) {
                    send(writer, &part)?;
                }
            }
            next_digest = Some(now + DIGEST_INTERVAL);
        }
        // Input first: share parts (settings and bonds, up to hundreds of
        // 2 KB parts at a time, and each status) wait in `shares` and go one
        // at a time, whenever nothing of the device stream is waiting. Each
        // kind keeps its own order.
        let item = if shares.is_empty() {
            match rx.recv_timeout(TICK) {
                Ok(item) => item,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        } else {
            match rx.try_recv() {
                Ok(item) => item,
                Err(TryRecvError::Empty) => {
                    if let Some(part) = shares.pop_front() {
                        send(writer, &part)?;
                    }
                    continue;
                }
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        };
        match item {
            Out::Frame(seq, message) => {
                if synced.is_some_and(|covered| seq > covered) {
                    send(writer, &message)?;
                }
            }
            Out::Pong(g, cookie, ping_time) if g == generation => {
                send(writer, &Message::Pong { cookie, ping_time })?;
            }
            Out::Sync(g) if g == generation => {
                let (covered, devices) = hub.snapshot(id);
                send(
                    writer,
                    &Message::Hello(Hello {
                        protocol_version: PROTOCOL_VERSION,
                        firmware: COMPUTER_FIRMWARE,
                        max_devices: u8::try_from(super::MAX_ROUTED).unwrap_or(u8::MAX),
                        max_payload: MAX_PAYLOAD,
                    }),
                )?;
                for device in &devices {
                    send(writer, device)?;
                }
                if synced.is_none() {
                    hub.set_state(id, LinkState::Connected);
                    next_digest = Some(Instant::now());
                }
                synced = Some(covered);
            }
            // Nor between another message's parts.
            Out::Control(g, message @ (Message::Share { .. } | Message::Cluster { .. }))
                if g == generation && !shares.is_empty() =>
            {
                shares.push_back(message);
            }
            Out::Control(g, message) if g == generation => send(writer, &message)?,
            Out::Share(message) => {
                if synced.is_some() {
                    shares.push_back(message);
                }
            }
            Out::Closed(g) if g == generation => return Err("the link closed".into()),
            Out::Stop => return Ok(()),
            Out::Pong(..) | Out::Sync(_) | Out::Control(..) | Out::Closed(_) => {} // an old link's
        }
    }
}

/// Reads the joined computer's frames until the link drops or `done`.
fn read(
    hub: &Arc<Computers>,
    id: &str,
    generation: u64,
    mut reader: LinkReader,
    tx: &Sender<Out>,
    done: &AtomicBool,
    start: Instant,
) {
    let mut last = Instant::now();
    while !done.load(Ordering::Relaxed) {
        let frame = match reader.next(Instant::now() + TICK) {
            Ok(Some(frame)) => frame,
            Ok(None) => {
                if last.elapsed() > SILENCE {
                    debug!("computers: nothing from {id} for 5 s");
                    break;
                }
                continue;
            }
            Err(e) => {
                debug!("computers: reading from {id}: {e}");
                break;
            }
        };
        last = Instant::now();
        let answer = match Message::decode(frame.kind, &frame.payload) {
            Ok(Message::Ping { cookie }) => Some(Out::Pong(generation, cookie, frame.timestamp)),
            Ok(Message::Sync) => Some(Out::Sync(generation)),
            Ok(Message::Pong { cookie, .. }) => {
                let round_trip = micros_since(start).wrapping_sub(cookie);
                hub.round_trip(id, u64::from(round_trip));
                None
            }
            Ok(message @ Message::Cluster { .. }) => {
                for reply in hub.cluster_in(id, true, &message) {
                    let _ = tx.send(Out::Control(generation, reply));
                }
                None
            }
            Ok(message @ Message::Share { .. }) => {
                for reply in hub.share_in(id, true, &message) {
                    let _ = tx.send(Out::Control(generation, reply));
                }
                None
            }
            Ok(Message::Error {
                code, frame_type, ..
            }) => {
                debug!("computers: {id} refused frame type 0x{frame_type:02x} (error {code})");
                None
            }
            Ok(message) => match hub.output_of_joined(id, message) {
                Ok(()) | Err(None) => None,
                Err(Some(code)) => {
                    debug!(
                        "computers: refused frame type 0x{:02x} from {id}",
                        frame.kind
                    );
                    Some(Out::Control(
                        generation,
                        Message::Error {
                            code,
                            frame_type: frame.kind,
                            frame_seq: frame.seq,
                        },
                    ))
                }
            },
            Err(_) => Some(Out::Control(
                generation,
                Message::Error {
                    code: UNKNOWN_TYPE,
                    frame_type: frame.kind,
                    frame_seq: frame.seq,
                },
            )),
        };
        if let Some(answer) = answer {
            let _ = tx.send(answer);
        }
    }
    let _ = tx.send(Out::Closed(generation));
}
