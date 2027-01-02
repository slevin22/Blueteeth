//! The MQTT connection (`rumqttc`), in its own thread.
//!
//! Commands are run as they come. Once a second it reads the state as the window does ([`super::snapshot`]),
//! and queues what changed. Node threads never wait for it: it only takes
//! the same short locks the window's event stream takes, and nothing is
//! ever sent to it. The queue holds one message per topic, so while the
//! broker is slow an older state is replaced by the newer one rather than
//! piling up; `rumqttc`'s own request channel is bounded and only filled
//! with `try_publish`.
//!
//! It connects with a last will (`<base>/status` = `offline`, retained),
//! says `online` once connected, subscribes to the command topics, and
//! publishes everything again after every reconnect. A lost connection is
//! retried after 1 s, doubling to a minute. Changed settings or a new
//! password reconnect at once; turning it off says `offline` first.
//!
//! The broker keeps the session while the link is down, so a command sent at
//! that moment comes after all. Only after a short break
//! ([`Session::starts_over`]): nobody expects an old one to be run later.
//!
//! **Clusters** (owner, 2026-12-17): Home Assistant is one setup for the
//! cluster, and one server connects at a time ([`Service::connects_elsewhere`]);
//! the others stand by and take over when it goes offline. Stepping down
//! disconnects without saying `offline`, as the next server says `online`;
//! a late `offline` (an old connection's last will) is answered with
//! `online` again.
//!
//! Its connection state and last error are kept for the window
//! ([`status`]). The password is given to `rumqttc` only; nothing here logs
//! it or puts it in the status.

// =============================================================================
// Imports
// =============================================================================

mod came;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use log::{debug, info, warn};
use rumqttc::{
    Client, ConnectReturnCode, Connection, ConnectionError, Event, LastWill, MqttOptions, Outgoing,
    Packet, Publish, QoS, RecvTimeoutError, TlsConfiguration, Transport,
};
use serde::Serialize;
use serde_json::{json, Value};

use self::came::Came;
use super::commands::{self, Actions, Command, NotCommand};
use super::discovery::{self, DEVICE_ENTITIES, HUB_ENTITIES, NODE_ENTITIES};
use super::secrets::{IdKey, Password, PasswordState, Secrets};
use super::snapshot::{self, Snapshot};
use super::topics::{self, publishable, valid_id, Topics, Tracker, OFFLINE, ONLINE};
use super::MqttSettings;
use crate::tls_client;
use crate::web::time::rfc3339;
use crate::web::Shared;

// =============================================================================
// Constants
// =============================================================================

/// How often the state is read and changes published.
const ROUND: Duration = Duration::from_secs(1);

/// How often the settings are looked at while MQTT is off.
const IDLE: Duration = Duration::from_secs(1);

/// First wait after a lost connection; doubles each time.
const FIRST_BACKOFF: Duration = Duration::from_secs(1);

/// Longest wait between tries.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Longest wait for a connection to be made (`rumqttc` gives up after 5 s).
const CONNECT_WAIT: Duration = Duration::from_secs(10);

/// After a break longer than this, the commands the broker kept meanwhile
/// are dropped. The next tries are 1, 3, 7, 15, 31 and 63 s after the loss.
const RESUME_WITHIN: Duration = Duration::from_secs(70);

/// How long the retained device states are listened to after connecting,
/// to clear devices forgotten while the service was away.
const CLEANUP: Duration = Duration::from_secs(5);

/// A node that hasn't been one of the cluster's for this long was removed:
/// Home Assistant forgets what its owner called it, so not at once.
const NODE_GONE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 5 * 60 });

/// A "Pair a device" that found nothing gives up this long after the scan
/// stops.
const PAIR_GRACE: Duration = Duration::from_secs(5);

/// How long "Pair a device" waits for a new device before it takes one that
/// is paired already.
const PAIRED_AFTER: Duration = Duration::from_secs(8);

/// `rumqttc`'s request channel.
const CHANNEL: usize = 64;

/// How long to look for more once a message has come: those already here are
/// taken together.
const MORE_WAIT: Duration = Duration::from_millis(1);

/// MQTT keep-alive.
const KEEP_ALIVE: Duration = Duration::from_secs(30);

// =============================================================================
// Types
// =============================================================================

/// What the window shows in its Home Assistant panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    /// `off`, `no_broker`, `connecting`, `connected`, `waiting` (to try
    /// again after an error) or `standby` (another server of the cluster
    /// connects).
    pub state: &'static str,
    /// The server that connects for the cluster, while standing by.
    pub by: Option<String>,
    /// The broker, `host:port`.
    pub broker: Option<String>,
    /// The last error, as people read it.
    pub error: Option<String>,
    /// When the last error happened (RFC 3339).
    pub error_at: Option<String>,
    /// Since when it's been connected (RFC 3339).
    pub connected_since: Option<String>,
    /// Seconds until the next try, while waiting.
    pub retry_s: Option<u64>,
}

/// What the client reads and acts on: the service, or a fake in tests.
pub trait Service: Actions + Send + Sync + 'static {
    /// The `mqtt` settings now.
    fn mqtt_settings(&self) -> MqttSettings;
    /// The state as the window has it.
    fn state(&self) -> Value;
    /// A command ran: the state from before it is out of date.
    fn changed(&self) {}
    /// In a cluster, the name of the server that connects instead of this
    /// one; `None` when this one connects.
    fn connects_elsewhere(&self) -> Option<String> {
        None
    }
}

/// Stops a client started with [`spawn`] (tests).
#[derive(Debug, Clone, Default)]
pub struct Stop(Arc<AtomicBool>);

/// The running client.
struct Runner<S: Service> {
    service: Arc<S>,
    secrets: Secrets,
    status: &'static Mutex<Status>,
    stop: Stop,
    session: Option<Session>,
    /// The password epoch last read ([`password_changed`]).
    epoch: u64,
    /// Devices forgotten (addresses): not published again unless they
    /// connect again.
    forgotten: HashSet<String>,
    /// "Pair a device" waiting for one in pairing mode.
    auto_pair: Option<AutoPair>,
}

/// One connection to one broker with one password.
struct Session {
    settings: MqttSettings,
    password: Option<Password>,
    broker: String,
    client: Client,
    connection: Connection,
    topics: Topics,
    connected: bool,
    connected_at: Option<Instant>,
    /// When the link was lost that this is trying to get back.
    lost_at: Option<Instant>,
    came: Came,
    backoff: Duration,
    retry_at: Option<Instant>,
    next_round: Instant,
    outbox: Outbox,
    tracker: Tracker,
    /// Devices published: id → address.
    devices: HashMap<String, String>,
    /// Device ids found retained on the broker after connecting.
    on_broker: HashSet<String>,
    /// The nodes on the broker, by when each was last one of this cluster's.
    nodes: HashMap<String, Instant>,
    cleanup_until: Option<Instant>,
    /// Discovery configs cleared this connection (discovery off).
    cleared: bool,
}

struct AutoPair {
    node: Option<String>,
    started: Instant,
}

/// Messages waiting for `rumqttc`'s channel: one per topic, the newest.
#[derive(Default)]
struct Outbox {
    order: VecDeque<String>,
    items: HashMap<String, (Vec<u8>, bool, QoS)>,
}

// =============================================================================
// Statics
// =============================================================================

/// The service's client's status.
static STATUS: Mutex<Status> = Mutex::new(Status::OFF);

/// Bumped when the password is changed, so the client reconnects.
static PASSWORD_EPOCH: AtomicU64 = AtomicU64::new(0);

// =============================================================================
// Public API
// =============================================================================

/// Starts the service's MQTT client in its own thread. It does nothing
/// while `mqtt.enabled` is off.
pub fn start(shared: Arc<Shared>) {
    let spawned = spawn(shared, Secrets::default_dir(), &STATUS, Stop::default());
    if let Err(e) = spawned {
        warn!("mqtt: can't start its thread: {e}");
    }
}

/// Starts a client for `service` (the service's own is [`start`]).
///
/// # Errors
/// If the thread can't be started.
pub fn spawn<S: Service>(
    service: Arc<S>,
    secrets: Secrets,
    status: &'static Mutex<Status>,
    stop: Stop,
) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new().name("mqtt".into()).spawn(move || {
        Runner {
            service,
            secrets,
            status,
            stop,
            session: None,
            epoch: u64::MAX,
            forgotten: HashSet::new(),
            auto_pair: None,
        }
        .run();
    })
}

/// The service's client's status, for the window.
#[must_use]
pub fn status() -> Status {
    STATUS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The password was changed: reconnect with the new one.
pub fn password_changed() {
    PASSWORD_EPOCH.fetch_add(1, Ordering::Relaxed);
}

impl Stop {
    /// Asks the client to say `offline`, disconnect and end.
    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl Status {
    /// Off.
    pub const OFF: Self = Self {
        state: "off",
        by: None,
        broker: None,
        error: None,
        error_at: None,
        connected_since: None,
        retry_s: None,
    };
}

impl Service for Shared {
    fn mqtt_settings(&self) -> MqttSettings {
        self.config().settings.mqtt.clone()
    }

    fn state(&self) -> Value {
        snapshot::read_state(self)
    }

    fn changed(&self) {
        self.state_changed();
    }

    fn connects_elsewhere(&self) -> Option<String> {
        self.computers().mqtt_elsewhere()
    }
}

// =============================================================================
// The loop
// =============================================================================

impl<S: Service> Runner<S> {
    fn run(mut self) {
        let ids = loop {
            if self.stop.stopped() {
                return;
            }
            match self.secrets.id_key() {
                Ok(ids) => break ids,
                Err(e) => {
                    if self.service.mqtt_settings().enabled {
                        self.set_error("off", None, &format!("Can't keep its device ids: {e}"));
                    }
                    thread::sleep(Duration::from_secs(10));
                }
            }
        };
        let mut ids = ids;
        let mut hub_id = ids.hub_id();
        while !self.stop.stopped() {
            let settings = self.service.mqtt_settings();
            if settings.enabled && !settings.host.trim().is_empty() {
                if let Some(by) = self.service.connects_elsewhere() {
                    if let Some(session) = self.session.take() {
                        info!("mqtt: {by} connects for the cluster now; this server stands by");
                        session.close(false);
                    }
                    self.update(|s| {
                        *s = Status {
                            state: "standby",
                            by: Some(by),
                            broker: Some(settings.broker()),
                            ..Status::OFF
                        }
                    });
                    thread::sleep(IDLE);
                    continue;
                }
            }
            if !settings.enabled || settings.host.trim().is_empty() {
                self.close();
                let state = if settings.enabled { "no_broker" } else { "off" };
                self.update(|s| {
                    *s = Status {
                        state,
                        ..Status::OFF
                    }
                });
                thread::sleep(IDLE);
                continue;
            }
            let epoch = PASSWORD_EPOCH.load(Ordering::Relaxed);
            if epoch != self.epoch {
                // The cluster's id key may have come: devices are named by it.
                if let Ok(now) = self.secrets.id_key() {
                    if now.hub_id() != hub_id {
                        info!("mqtt: device ids are the cluster's now");
                        hub_id = now.hub_id();
                        ids = now;
                        self.close();
                    }
                }
            }
            let same = self
                .session
                .as_ref()
                .is_some_and(|s| s.settings == settings);
            if !same || epoch != self.epoch {
                self.epoch = epoch;
                let password = match self.secrets.password_for(&settings) {
                    PasswordState::Set(p) => Some(p),
                    PasswordState::None | PasswordState::OtherBroker => None,
                };
                let unchanged = self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.settings == settings && s.password == password);
                if !unchanged {
                    self.close();
                    match Session::open(&settings, password, &ids) {
                        Ok(session) => {
                            info!("mqtt: connecting to {}", session.broker);
                            self.update(|s| {
                                *s = Status {
                                    state: "connecting",
                                    broker: Some(settings.broker()),
                                    ..Status::OFF
                                };
                            });
                            self.session = Some(session);
                        }
                        Err(e) => {
                            self.set_error("waiting", Some(settings.broker()), &e);
                            self.update(|s| s.retry_s = Some(5));
                            thread::sleep(Duration::from_secs(5));
                            self.epoch = u64::MAX; // try again
                            continue;
                        }
                    }
                }
            }
            self.step(&ids, &hub_id);
        }
        self.close();
    }

    /// One round: publish what changed if it's time, then serve the
    /// connection until the next is due or a command comes.
    fn step(&mut self, ids: &IdKey, hub_id: &str) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let now = Instant::now();
        if let Some(at) = session.retry_at {
            if now < at {
                thread::sleep((at - now).min(ROUND));
                let left = at.saturating_duration_since(Instant::now()).as_secs();
                self.update(|s| s.retry_s = Some(left));
                return;
            }
            session.retry_at = None;
            self.update(|s| {
                s.state = "connecting";
                s.retry_s = None;
            });
        }
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.connected && now >= session.next_round {
            session.next_round = now + ROUND;
            let snap = filtered(self.service.as_ref(), ids, &mut self.forgotten);
            session.round(&snap, hub_id, &mut self.forgotten, now);
            auto_pair(self.service.as_ref(), &mut self.auto_pair, &snap, now);
        }
        let deadline = if session.connected {
            session.next_round
        } else {
            now + ROUND
        };
        let mut messages = Vec::new();
        match session.poll(deadline, &mut messages) {
            Polled::Connected => {
                info!("mqtt: connected to {}", session.broker);
                let since = rfc3339(SystemTime::now());
                self.update(|s| {
                    s.state = "connected";
                    s.connected_since = Some(since.clone());
                    s.retry_s = None;
                });
            }
            Polled::Lost(why) => {
                let wait = session.backoff;
                let broker = session.broker.clone();
                warn!(
                    "mqtt: {broker}: {why}; trying again in {} s",
                    wait.as_secs()
                );
                self.set_error("waiting", Some(broker), &why);
                self.update(|s| {
                    s.connected_since = None;
                    s.retry_s = Some(wait.as_secs());
                });
            }
            Polled::Served => {}
        }
        // Whatever ended it: a command that came just before the link was
        // lost may have been acknowledged, and then doesn't come again.
        for (topic, payload, retained) in messages {
            self.message(ids, &topic, &payload, retained);
        }
    }

    /// A message on a subscribed topic.
    fn message(&mut self, ids: &IdKey, topic: &str, payload: &[u8], retained: bool) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if topic == session.topics.status() {
            if payload == OFFLINE.as_bytes() {
                session
                    .outbox
                    .push(topic, ONLINE.into(), true, QoS::AtLeastOnce);
            }
            return;
        }
        if let Some(id) = session.topics.device_state_id(topic) {
            if retained && !payload.is_empty() && session.cleanup_until.is_some() {
                session.on_broker.insert(id.to_owned());
            }
            return;
        }
        if let Some(serial) = session.topics.node_state_serial(topic) {
            if retained && !payload.is_empty() {
                let now = Instant::now();
                session.nodes.entry(serial.to_owned()).or_insert(now);
            }
            return;
        }
        let origin = format!("MQTT topic {topic} on {}", session.broker);
        let command = match commands::parse(&session.topics, topic, payload, retained) {
            Ok(command) => command,
            Err(NotCommand::Topic) => return,
            Err(NotCommand::Retained) => {
                warn!("mqtt: ignored a retained command on {topic}; commands are never retained");
                return;
            }
            Err(NotCommand::Payload(what)) => {
                warn!("mqtt: {topic}: no command {what:?}");
                session.result(topic, false, &format!("No command {what:?}"));
                return;
            }
        };
        let snap = filtered(self.service.as_ref(), ids, &mut self.forgotten);
        let outcome = commands::run(&command, &snap, self.service.as_ref(), &origin);
        self.service.changed();
        if let Some(address) = outcome.forgotten {
            self.forgotten.insert(address);
        }
        if command == Command::PairStop {
            self.auto_pair = None;
        }
        if let Some(node) = outcome.auto_pair {
            self.auto_pair = Some(AutoPair {
                node,
                started: Instant::now(),
            });
        }
        if let Some(session) = self.session.as_mut() {
            session.result(topic, outcome.ok, &outcome.text);
            session.next_round = Instant::now(); // show the change soon
        }
    }

    /// Says `offline` and disconnects, if connected.
    fn close(&mut self) {
        if let Some(session) = self.session.take() {
            info!("mqtt: disconnecting from {}", session.broker);
            session.close(true);
        }
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        change(&mut self.status.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn set_error(&self, state: &'static str, broker: Option<String>, error: &str) {
        let at = rfc3339(SystemTime::now());
        self.update(|s| {
            s.state = state;
            if broker.is_some() {
                s.broker = broker;
            }
            s.error = Some(error.to_owned());
            s.error_at = Some(at);
        });
    }
}

/// What came of serving the connection.
enum Polled {
    Connected,
    Lost(String),
    /// The time was up, or messages came.
    Served,
}

/// A message that came: topic, payload, and whether the broker had kept it.
type Received = (String, Vec<u8>, bool);

impl Session {
    fn open(
        settings: &MqttSettings,
        password: Option<Password>,
        ids: &IdKey,
    ) -> Result<Self, String> {
        let topics = Topics::new(settings);
        let mut options = MqttOptions::new(ids.client_id(), settings.host.trim(), settings.port);
        options
            .set_keep_alive(KEEP_ALIVE)
            .set_clean_session(false)
            .set_max_packet_size(64 * 1024, 256 * 1024)
            .set_last_will(LastWill::new(
                topics.status(),
                OFFLINE,
                QoS::AtLeastOnce,
                true,
            ));
        if !settings.username.is_empty() || password.is_some() {
            let secret = password.as_ref().map_or("", Password::expose);
            options.set_credentials(settings.username.clone(), secret);
        }
        if settings.tls {
            let config = tls_client::config(&settings.ca_file).map_err(|e| format!("TLS: {e}"))?;
            options.set_transport(Transport::tls_with_config(TlsConfiguration::Rustls(
                Arc::new(config),
            )));
        }
        let (client, connection) = Client::new(options, CHANNEL);
        Ok(Self {
            settings: settings.clone(),
            password,
            broker: settings.broker(),
            client,
            connection,
            topics,
            connected: false,
            connected_at: None,
            lost_at: None,
            came: Came::default(),
            backoff: FIRST_BACKOFF,
            retry_at: None,
            next_round: Instant::now(),
            outbox: Outbox::default(),
            tracker: Tracker::default(),
            devices: HashMap::new(),
            on_broker: HashSet::new(),
            nodes: HashMap::new(),
            cleanup_until: None,
            cleared: false,
        })
    }

    /// Serves the connection until `deadline` (longer while connecting:
    /// `rumqttc` gives up after 5 s itself), or until messages have come and
    /// no more are waiting; they go to `messages`.
    fn poll(&mut self, deadline: Instant, messages: &mut Vec<Received>) -> Polled {
        loop {
            // Only once connected: `rumqttc` reads its channel after that, and
            // messages waiting in it would leave no room to subscribe.
            if self.connected {
                self.outbox.drain(&self.client);
            }
            let now = Instant::now();
            let wait = if self.connected {
                deadline
                    .saturating_duration_since(now)
                    .min(if messages.is_empty() {
                        Duration::from_millis(100)
                    } else {
                        MORE_WAIT
                    })
            } else {
                CONNECT_WAIT
            };
            match self.connection.recv_timeout(wait) {
                Err(RecvTimeoutError::Timeout) if !self.connected => {
                    return self.lost("The broker didn't answer in time".into(), messages);
                }
                Err(RecvTimeoutError::Timeout) if !messages.is_empty() => return Polled::Served,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return self.lost("the connection closed".into(), messages)
                }
                Ok(Err(e)) => return self.lost(error_text(&e), messages),
                Ok(Ok(Event::Incoming(Packet::ConnAck(ack)))) => {
                    if self.starts_over(ack.session_present) {
                        continue;
                    }
                    self.connected_now();
                    return Polled::Connected;
                }
                Ok(Ok(Event::Incoming(Packet::Publish(p)))) => {
                    self.receive(&p, messages);
                }
                Ok(Ok(_)) => {}
            }
            if let Some(until) = self.cleanup_until {
                if Instant::now() >= until {
                    self.cleanup_until = None;
                    let _ = self
                        .client
                        .try_unsubscribe(self.topics.device_states_filter());
                    let _ = self
                        .client
                        .try_unsubscribe(self.topics.node_states_filter());
                }
            }
            if Instant::now() >= deadline && self.connected {
                return Polled::Served;
            }
        }
    }

    /// Whether to connect again at once, `kept` being whether the broker kept
    /// the session. One it kept since long ago, or for another run or server,
    /// may hold old commands: it is ended by connecting once with a clean one.
    fn starts_over(&mut self, kept: bool) -> bool {
        let options = &mut self.connection.eventloop.mqtt_options;
        let ending = options.clean_session();
        let recent = self.lost_at.is_some_and(|at| at.elapsed() < RESUME_WITHIN);
        if !kept {
            self.came = Came::default(); // packet ids begin again
        }
        if !ending && (!kept || recent) {
            return false;
        }
        options.set_clean_session(!ending);
        if ending {
            self.lost_at = Some(Instant::now()); // nothing old is left in it
        }
        self.connection.eventloop.clean();
        true
    }

    /// Takes in a message, unless the broker sent it before.
    fn receive(&mut self, message: &Publish, messages: &mut Vec<Received>) {
        if self.came.before(message) {
            debug!("mqtt: {} came again; not run twice", message.topic);
            return;
        }
        let payload = message.payload.to_vec();
        messages.push((message.topic.clone(), payload, message.retain));
    }

    fn connected_now(&mut self) {
        self.connected = true;
        self.connected_at = Some(Instant::now());
        self.tracker.clear();
        self.cleared = false;
        self.next_round = Instant::now();
        self.outbox
            .push(&self.topics.status(), ONLINE.into(), true, QoS::AtLeastOnce);
        for filter in self.topics.command_filters() {
            let _ = self.client.try_subscribe(filter, QoS::AtLeastOnce);
        }
        let _ = self
            .client
            .try_subscribe(self.topics.device_states_filter(), QoS::AtLeastOnce);
        let _ = self
            .client
            .try_subscribe(self.topics.node_states_filter(), QoS::AtLeastOnce);
        // A late `offline` from another server's old connection is answered.
        let _ = self
            .client
            .try_subscribe(self.topics.status(), QoS::AtLeastOnce);
        self.on_broker.clear();
        self.cleanup_until = Some(Instant::now() + CLEANUP);
    }

    fn lost(&mut self, why: String, messages: &mut Vec<Received>) -> Polled {
        if self.connected {
            self.lost_at = Some(Instant::now());
        }
        self.connected = false;
        // What came in with the loss, which `rumqttc` would only tell after
        // the next connect.
        for event in std::mem::take(&mut self.connection.eventloop.state.events) {
            if let Event::Incoming(Packet::Publish(p)) = event {
                self.receive(&p, messages);
            }
        }
        // Only after one that lasted: two servers that can't reach each other
        // end each other's connection, as both use the cluster's client id.
        let connected = self.connected_at.take().map(|at| at.elapsed());
        if connected.is_some_and(|lasted| lasted >= MAX_BACKOFF) {
            self.backoff = FIRST_BACKOFF;
        }
        // Everything is published again once connected.
        self.outbox = Outbox::default();
        self.connection.eventloop.pending.clear();
        self.retry_at = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
        Polled::Lost(why)
    }

    /// Queues what changed in `snap`, and clears devices that are gone.
    fn round(
        &mut self,
        snap: &Snapshot,
        hub_id: &str,
        forgotten: &mut HashSet<String>,
        now: Instant,
    ) {
        let discovery = self.settings.discovery;
        let topics = self.topics.clone();
        self.state(&topics.hub_state(), &topics::hub_json(snap));
        if discovery {
            for (topic, config) in discovery::hub(&topics, hub_id) {
                self.state(&topic, &config);
            }
        }
        for node in &snap.nodes {
            self.nodes.insert(node.serial.clone(), now);
            self.state(&topics.node_state(&node.serial), &topics::node_json(node));
            if discovery {
                for (topic, config) in discovery::node(&topics, hub_id, node) {
                    self.state(&topic, &config);
                }
            }
        }
        let gone = |at: &Instant| now.saturating_duration_since(*at) >= NODE_GONE;
        let removed: Vec<String> = self
            .nodes
            .iter()
            .filter(|(_, at)| gone(at))
            .map(|(serial, _)| serial.clone())
            .collect();
        for serial in removed {
            info!("mqtt: a node was removed; removing it from the broker");
            self.nodes.remove(&serial);
            let object = discovery::node_object(&serial);
            if discovery {
                for topic in discovery::config_topics(&topics, &object, NODE_ENTITIES) {
                    self.clear(&topic);
                }
            }
            self.clear(&topics.node_state(&serial));
        }
        let mut listed = HashSet::new();
        let plays_on_choices = snap.plays_on_choices();
        for device in &snap.devices {
            listed.insert(device.id.clone());
            let signal = self.tracker.signal(&device.id, device.signal, now);
            self.state(
                &topics.device_state(&device.id),
                &topics::device_json(device, signal),
            );
            if discovery {
                for (topic, config) in discovery::device(&topics, hub_id, device, &plays_on_choices)
                {
                    self.state(&topic, &config);
                }
            }
            self.devices
                .insert(device.id.clone(), device.address.clone());
        }
        let gone: Vec<(String, String)> = self
            .devices
            .iter()
            .filter(|(id, _)| !listed.contains(*id))
            .map(|(id, a)| (id.clone(), a.clone()))
            .collect();
        for (id, address) in gone {
            info!("mqtt: a device was forgotten; removing it from the broker");
            self.devices.remove(&id);
            forgotten.insert(address);
            self.clear_device(&id);
        }
        if self.cleanup_until.is_none() {
            for id in std::mem::take(&mut self.on_broker) {
                if !listed.contains(&id) {
                    debug!("mqtt: clearing device {id}, which isn't paired any more");
                    self.clear_device(&id);
                }
            }
        }
        if !discovery && !self.cleared {
            // Discovery was turned off: take Blueteeth out of Home Assistant.
            self.cleared = true;
            let mut all =
                discovery::config_topics(&topics, &discovery::hub_object(hub_id), HUB_ENTITIES);
            for node in &snap.nodes {
                all.extend(discovery::config_topics(
                    &topics,
                    &discovery::node_object(&node.serial),
                    NODE_ENTITIES,
                ));
            }
            for device in &snap.devices {
                all.extend(discovery::config_topics(
                    &topics,
                    &discovery::device_object(&device.id),
                    DEVICE_ENTITIES,
                ));
            }
            for topic in all {
                self.clear(&topic);
            }
        }
    }

    /// Queues `value` (retained) if it changed.
    fn state(&mut self, topic: &str, value: &Value) {
        if let Some(payload) = self.tracker.changed(topic, value.to_string()) {
            self.outbox
                .push(topic, payload.into_bytes(), true, QoS::AtLeastOnce);
        }
    }

    /// Queues an empty retained message: the broker drops what it kept.
    fn clear(&mut self, topic: &str) {
        self.tracker.forget(topic);
        self.outbox.push(topic, Vec::new(), true, QoS::AtLeastOnce);
    }

    fn clear_device(&mut self, id: &str) {
        let topics = self.topics.clone();
        if self.settings.discovery {
            for topic in
                discovery::config_topics(&topics, &discovery::device_object(id), DEVICE_ENTITIES)
            {
                self.clear(&topic);
            }
        }
        self.clear(&topics.device_state(id));
    }

    /// `<base>/result`: what a command did.
    fn result(&mut self, topic: &str, ok: bool, text: &str) {
        let payload = json!({ "topic": topic, "ok": ok, "message": text }).to_string();
        let result = self.topics.result();
        self.outbox
            .push(&result, payload.into_bytes(), false, QoS::AtMostOnce);
    }

    /// Disconnects, saying `offline` first if `say_offline` (not when
    /// another server of the cluster takes over).
    fn close(mut self, say_offline: bool) {
        if !self.connected {
            return;
        }
        if say_offline {
            // Or the broker would keep commands for it until it's back.
            for filter in self.topics.command_filters() {
                if let Err(e) = self.client.try_unsubscribe(filter) {
                    debug!("mqtt: can't unsubscribe: {e}");
                }
            }
            let _ = self
                .client
                .try_publish(self.topics.status(), QoS::AtLeastOnce, true, OFFLINE);
        }
        let _ = self.client.try_disconnect();
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            match self.connection.recv_timeout(Duration::from_millis(100)) {
                Ok(Ok(Event::Outgoing(Outgoing::Disconnect))) | Ok(Err(_)) => break,
                Err(RecvTimeoutError::Disconnected) => break,
                _ => {}
            }
        }
    }
}

impl Outbox {
    fn push(&mut self, topic: &str, payload: Vec<u8>, retain: bool, qos: QoS) {
        if !publishable(topic) {
            warn!("mqtt: not publishing to {topic:?}");
            return;
        }
        if self
            .items
            .insert(topic.to_owned(), (payload, retain, qos))
            .is_none()
        {
            self.order.push_back(topic.to_owned());
        }
    }

    /// Hands messages to `rumqttc` until its channel is full.
    fn drain(&mut self, client: &Client) {
        while let Some(topic) = self.order.front() {
            let Some((payload, retain, qos)) = self.items.get(topic) else {
                self.order.pop_front();
                continue;
            };
            if client
                .try_publish(topic.clone(), *qos, *retain, payload.clone())
                .is_err()
            {
                return; // full: the rest waits, and newer states replace it
            }
            self.items.remove(topic);
            self.order.pop_front();
        }
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// The snapshot without forgotten devices (until they connect again), and
/// without nodes whose serial can't be a topic level.
fn filtered<S: Service + ?Sized>(
    service: &S,
    ids: &IdKey,
    forgotten: &mut HashSet<String>,
) -> Snapshot {
    let mut snap = Snapshot::from_state(&service.state(), ids);
    snap.nodes.retain(|n| valid_id(&n.serial));
    snap.devices.retain(|d| {
        if d.connected {
            forgotten.remove(&d.address);
            true
        } else {
            !forgotten.contains(&d.address)
        }
    });
    snap
}

/// "Pair a device": pairs the first controller in pairing mode the scan
/// finds; after [`PAIRED_AFTER`] without a new one, one that is paired
/// already is paired again. Never a keyboard or mouse: whoever can send to
/// the broker would have one of their own type on this PC. Those are paired
/// in the window, by somebody who sees which.
fn auto_pair<S: Service + ?Sized>(
    service: &S,
    waiting: &mut Option<AutoPair>,
    snap: &Snapshot,
    now: Instant,
) {
    let Some(wait) = waiting.as_ref() else {
        return;
    };
    if snap.pairing {
        *waiting = None;
        return;
    }
    let waited = now.saturating_duration_since(wait.started);
    let again = snap
        .paired_candidates
        .first()
        .filter(|_| snap.looking && waited >= PAIRED_AFTER);
    if let Some(address) = snap.candidates.first().or(again) {
        match service.pair(address, wait.node.as_deref()) {
            Ok(text) => info!("mqtt: found a controller in pairing mode; {text}"),
            Err(e) => warn!("mqtt: found a controller in pairing mode but couldn't pair it: {e}"),
        }
        *waiting = None;
    } else if !snap.looking && waited > PAIR_GRACE {
        info!(
            "mqtt: no controller in pairing mode was found (a keyboard or mouse is paired on the \
             Pair page)"
        );
        *waiting = None;
    }
}

/// A connection error as the window says it. Never holds the password.
fn error_text(e: &ConnectionError) -> String {
    match e {
        ConnectionError::ConnectionRefused(code) => match code {
            ConnectReturnCode::BadUserNamePassword => {
                "The broker refused the user name or password".into()
            }
            ConnectReturnCode::NotAuthorized => "The broker refused: not authorised".into(),
            ConnectReturnCode::BadClientId => "The broker refused the client id".into(),
            ConnectReturnCode::ServiceUnavailable => "The broker is unavailable".into(),
            other => format!("The broker refused the connection ({other:?})"),
        },
        ConnectionError::Io(io) => format!("Can't reach the broker: {io}"),
        ConnectionError::NetworkTimeout | ConnectionError::FlushTimeout => {
            "The broker didn't answer in time".into()
        }
        ConnectionError::Tls(tls) => format!("TLS: {tls}"),
        other => other.to_string(),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests fail loudly by design
mod tests;
