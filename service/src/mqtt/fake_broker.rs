//! A minimal MQTT 3.1.1 broker for tests: CONNECT (with will, user and
//! password), PUBLISH (QoS 0 and 1, retained), SUBSCRIBE with `+` and `#`
//! (retained messages sent with the retain flag), UNSUBSCRIBE, PINGREQ and
//! DISCONNECT; a connection that drops without DISCONNECT publishes its
//! will. Everything it saw can be asked for.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

/// What a client sent in its CONNECT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect {
    pub client_id: String,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Topic, payload, retain.
    pub will: Option<(String, Vec<u8>, bool)>,
}

/// A client's writer and its subscriptions.
type Client = (Arc<Mutex<TcpStream>>, Arc<Mutex<Vec<String>>>);

#[derive(Default)]
struct Inner {
    retained: HashMap<String, Vec<u8>>,
    published: Vec<(String, Vec<u8>)>,
    connects: Vec<Connect>,
    clients: Vec<Client>,
    /// Hang up on whoever sends this many more messages, once.
    hang_up_after: Option<usize>,
}

/// The broker; it runs until the test ends.
pub struct Broker {
    port: u16,
    inner: Arc<Mutex<Inner>>,
}

impl Broker {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let inner = Arc::new(Mutex::new(Inner::default()));
        let shared = inner.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = shared.clone();
                thread::spawn(move || serve(stream, &shared));
            }
        });
        Self { port, inner }
    }

    /// Hangs up, once, when `messages` more have been published.
    pub fn hang_up_after(&self, messages: usize) {
        self.inner.lock().unwrap().hang_up_after = Some(messages);
    }

    /// Sends a message to the subscribers and hangs up on them.
    pub fn send_and_hang_up(&self, topic: &str, payload: &[u8]) {
        self.send(topic, payload, false);
        for (writer, _) in &self.inner.lock().unwrap().clients {
            let _ = writer.lock().unwrap().shutdown(std::net::Shutdown::Both);
        }
    }

    /// How many CONNECTs came.
    pub fn connects(&self) -> usize {
        self.inner.lock().unwrap().connects.len()
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The latest CONNECT.
    pub fn connect(&self) -> Option<Connect> {
        self.inner.lock().unwrap().connects.last().cloned()
    }

    pub fn retained(&self, topic: &str) -> Option<Vec<u8>> {
        self.inner.lock().unwrap().retained.get(topic).cloned()
    }

    /// Keeps a retained message, as if published before.
    pub fn retain(&self, topic: &str, payload: &[u8]) {
        self.inner
            .lock()
            .unwrap()
            .retained
            .insert(topic.into(), payload.to_vec());
    }

    pub fn last_published(&self, topic: &str) -> Option<Vec<u8>> {
        let inner = self.inner.lock().unwrap();
        inner
            .published
            .iter()
            .rev()
            .find(|(t, _)| t == topic)
            .map(|(_, p)| p.clone())
    }

    /// Every payload published, as text.
    pub fn all_payloads(&self) -> String {
        let inner = self.inner.lock().unwrap();
        inner
            .published
            .iter()
            .map(|(t, p)| format!("{t} {}\n", String::from_utf8_lossy(p)))
            .collect()
    }

    /// Sends a message to the subscribers, with this retain flag.
    pub fn send(&self, topic: &str, payload: &[u8], retain: bool) {
        deliver(&self.inner, topic, payload, retain);
    }
}

fn serve(stream: TcpStream, inner: &Arc<Mutex<Inner>>) {
    let writer = Arc::new(Mutex::new(stream.try_clone().unwrap()));
    let subs = Arc::new(Mutex::new(Vec::<String>::new()));
    inner
        .lock()
        .unwrap()
        .clients
        .push((writer.clone(), subs.clone()));
    let mut reader = stream;
    let mut will = None;
    let mut clean = false;
    while let Some((kind, body)) = read_packet(&mut reader) {
        let mut at = 0;
        match kind >> 4 {
            1 => {
                let _protocol = string(&body, &mut at);
                let _level = body[at];
                let flags = body[at + 1];
                at += 4;
                let client_id = string(&body, &mut at);
                if flags & 0x04 != 0 {
                    let topic = string(&body, &mut at);
                    let payload = bytes(&body, &mut at);
                    will = Some((topic, payload, flags & 0x20 != 0));
                }
                let username = (flags & 0x80 != 0).then(|| string(&body, &mut at));
                let password =
                    (flags & 0x40 != 0).then(|| String::from_utf8(bytes(&body, &mut at)).unwrap());
                inner.lock().unwrap().connects.push(Connect {
                    client_id,
                    username,
                    password,
                    will: will.clone(),
                });
                write(&writer, &[0x20, 2, 0, 0]);
            }
            3 => {
                let retain = kind & 1 != 0;
                let qos = (kind >> 1) & 3;
                let topic = string(&body, &mut at);
                let pkid = if qos > 0 {
                    let id = [body[at], body[at + 1]];
                    at += 2;
                    Some(id)
                } else {
                    None
                };
                let payload = body[at..].to_vec();
                {
                    let mut inner = inner.lock().unwrap();
                    if retain {
                        if payload.is_empty() {
                            inner.retained.remove(&topic);
                        } else {
                            inner.retained.insert(topic.clone(), payload.clone());
                        }
                    }
                    inner.published.push((topic.clone(), payload.clone()));
                    if let Some(left) = &mut inner.hang_up_after {
                        *left = left.saturating_sub(1);
                        if *left == 0 {
                            inner.hang_up_after = None;
                            let _ = reader.shutdown(std::net::Shutdown::Both);
                            break;
                        }
                    }
                }
                deliver(inner, &topic, &payload, false);
                if let Some([a, b]) = pkid {
                    write(&writer, &[0x40, 2, a, b]);
                }
            }
            8 => {
                let pkid = [body[0], body[1]];
                at = 2;
                let mut granted = Vec::new();
                let mut filters = Vec::new();
                while at < body.len() {
                    filters.push(string(&body, &mut at));
                    at += 1;
                    granted.push(0u8);
                }
                let mut ack = vec![0x90, 2 + granted.len() as u8, pkid[0], pkid[1]];
                ack.extend(granted);
                write(&writer, &ack);
                let retained: Vec<(String, Vec<u8>)> = {
                    let inner = inner.lock().unwrap();
                    inner
                        .retained
                        .iter()
                        .filter(|(t, _)| filters.iter().any(|f| matches(f, t)))
                        .map(|(t, p)| (t.clone(), p.clone()))
                        .collect()
                };
                subs.lock().unwrap().extend(filters);
                for (topic, payload) in retained {
                    write(&writer, &publish(&topic, &payload, true));
                }
            }
            10 => {
                let pkid = [body[0], body[1]];
                at = 2;
                while at < body.len() {
                    let filter = string(&body, &mut at);
                    subs.lock().unwrap().retain(|f| *f != filter);
                }
                write(&writer, &[0xB0, 2, pkid[0], pkid[1]]);
            }
            12 => write(&writer, &[0xD0, 0]),
            14 => {
                clean = true;
                break;
            }
            _ => {}
        }
    }
    subs.lock().unwrap().clear();
    if !clean {
        if let Some((topic, payload, retain)) = will {
            {
                let mut inner = inner.lock().unwrap();
                if retain {
                    inner.retained.insert(topic.clone(), payload.clone());
                }
                inner.published.push((topic.clone(), payload.clone()));
            }
            deliver(inner, &topic, &payload, false);
        }
    }
}

fn deliver(inner: &Arc<Mutex<Inner>>, topic: &str, payload: &[u8], retain: bool) {
    let clients: Vec<_> = inner.lock().unwrap().clients.clone();
    for (writer, subs) in clients {
        if subs.lock().unwrap().iter().any(|f| matches(f, topic)) {
            write(&writer, &publish(topic, payload, retain));
        }
    }
}

fn publish(topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend((topic.len() as u16).to_be_bytes());
    body.extend(topic.as_bytes());
    body.extend(payload);
    let mut packet = vec![0x30 | u8::from(retain)];
    let mut len = body.len();
    loop {
        let mut byte = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            byte |= 0x80;
        }
        packet.push(byte);
        if len == 0 {
            break;
        }
    }
    packet.extend(body);
    packet
}

fn write(writer: &Arc<Mutex<TcpStream>>, bytes: &[u8]) {
    let _ = writer.lock().unwrap().write_all(bytes);
}

fn read_packet(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut byte = [0u8; 1];
    stream.read_exact(&mut byte).ok()?;
    let kind = byte[0];
    let mut len = 0usize;
    let mut shift = 0;
    loop {
        stream.read_exact(&mut byte).ok()?;
        len |= usize::from(byte[0] & 0x7F) << shift;
        if byte[0] & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    let mut body = vec![0; len];
    stream.read_exact(&mut body).ok()?;
    Some((kind, body))
}

fn bytes(body: &[u8], at: &mut usize) -> Vec<u8> {
    let len = usize::from(u16::from_be_bytes([body[*at], body[*at + 1]]));
    let out = body[*at + 2..*at + 2 + len].to_vec();
    *at += 2 + len;
    out
}

fn string(body: &[u8], at: &mut usize) -> String {
    String::from_utf8(bytes(body, at)).unwrap()
}

/// MQTT topic matching with `+` and `#`.
fn matches(filter: &str, topic: &str) -> bool {
    let mut f = filter.split('/');
    let mut t = topic.split('/');
    loop {
        match (f.next(), t.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

#[test]
fn filters_match_as_mqtt_says() {
    assert!(matches("a/+/c", "a/b/c"));
    assert!(matches("a/#", "a/b/c"));
    assert!(!matches("a/+", "a/b/c"));
    assert!(!matches("a/b", "a/c"));
}
