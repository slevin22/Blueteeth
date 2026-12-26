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

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use log::{debug, info, warn};
use rumqttc::{
    Client, ConnectReturnCode, Connection, ConnectionError, Event, LastWill, MqttOptions, Outgoing,
    Packet, QoS, RecvTimeoutError, TlsConfiguration, Transport,
};
use serde::Serialize;
use serde_json::{json, Value};

use super::commands::{self, Actions, Command, NotCommand};
use super::discovery::{self, DEVICE_ENTITIES, HUB_ENTITIES, NODE_ENTITIES};
use super::secrets::{IdKey, Password, PasswordState, Secrets};
use super::settings::MqttSettings;
use super::snapshot::{self, Snapshot};
use super::topics::{self, publishable, valid_id, Topics, Tracker, OFFLINE, ONLINE};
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

/// How long the retained device states are listened to after connecting,
/// to clear devices forgotten while the service was away.
const CLEANUP: Duration = Duration::from_secs(5);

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
    backoff: Duration,
    retry_at: Option<Instant>,
    next_round: Instant,
    outbox: Outbox,
    tracker: Tracker,
    /// Devices published: id → address.
    devices: HashMap<String, String>,
    /// Device ids found retained on the broker after connecting.
    on_broker: HashSet<String>,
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
        // lost has been acknowledged, so the broker won't send it again.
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
            .set_clean_session(true)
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
            backoff: FIRST_BACKOFF,
            retry_at: None,
            next_round: Instant::now(),
            outbox: Outbox::default(),
            tracker: Tracker::default(),
            devices: HashMap::new(),
            on_broker: HashSet::new(),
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
                    return self.lost("The broker didn't answer in time".into());
                }
                Err(RecvTimeoutError::Timeout) if !messages.is_empty() => return Polled::Served,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return self.lost("the connection closed".into())
                }
                Ok(Err(e)) => return self.lost(error_text(&e)),
                Ok(Ok(Event::Incoming(Packet::ConnAck(_)))) => {
                    self.connected_now();
                    return Polled::Connected;
                }
                Ok(Ok(Event::Incoming(Packet::Publish(p)))) => {
                    messages.push((p.topic.clone(), p.payload.to_vec(), p.retain));
                }
                Ok(Ok(_)) => {}
            }
            if let Some(until) = self.cleanup_until {
                if Instant::now() >= until {
                    self.cleanup_until = None;
                    let _ = self
                        .client
                        .try_unsubscribe(self.topics.device_states_filter());
                }
            }
            if Instant::now() >= deadline && self.connected {
                return Polled::Served;
            }
        }
    }

    fn connected_now(&mut self) {
        self.connected = true;
        self.backoff = FIRST_BACKOFF;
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
        // A late `offline` from another server's old connection is answered.
        let _ = self
            .client
            .try_subscribe(self.topics.status(), QoS::AtLeastOnce);
        self.on_broker.clear();
        self.cleanup_until = Some(Instant::now() + CLEANUP);
    }

    fn lost(&mut self, why: String) -> Polled {
        self.connected = false;
        // Everything is published again once connected.
        self.outbox = Outbox::default();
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
            self.state(&topics.node_state(&node.serial), &topics::node_json(node));
            if discovery {
                for (topic, config) in discovery::node(&topics, hub_id, node) {
                    self.state(&topic, &config);
                }
            }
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
mod tests {
    use super::super::commands::tests::Fake;
    use super::super::fake_broker::Broker;
    use super::super::secrets::tests::temp_dir;
    use super::super::snapshot::tests::{key, state};
    use super::*;

    /// The service, faked: settings and state to change, actions recorded.
    struct FakeService {
        settings: Mutex<MqttSettings>,
        state: Mutex<Value>,
        actions: Fake,
    }

    impl Actions for FakeService {
        fn node_bluetooth(&self, serial: &str, on: bool) -> Result<String, String> {
            self.actions.node_bluetooth(serial, on)
        }
        fn node_action(&self, serial: &str, action: u8) -> Result<String, String> {
            self.actions.node_action(serial, action)
        }
        fn reconnect(&self, address: &str) -> Result<String, String> {
            self.actions.reconnect(address)
        }
        fn reconnect_bluetooth(&self, address: &str) -> Result<String, String> {
            self.actions.reconnect_bluetooth(address)
        }
        fn forget(&self, address: &str) -> Result<String, String> {
            // As the service: the device goes from the state.
            let mut state = self.state.lock().unwrap();
            if let Some(devices) = state["devices"].as_array_mut() {
                devices.retain(|d| d["address"] != address);
            }
            drop(state);
            self.actions.forget(address)
        }
        fn start_scan(&self, node: Option<&str>) -> Result<String, String> {
            self.actions.start_scan(node)
        }
        fn stop_scan(&self) -> Result<String, String> {
            self.actions.stop_scan()
        }
        fn pair(&self, address: &str, node: Option<&str>) -> Result<String, String> {
            self.actions.pair(address, node)
        }
        fn patch_device(&self, address: &str, patch: &Value) -> Result<String, String> {
            self.actions.patch_device(address, patch)
        }
        fn identify_device(&self, address: &str) -> Result<String, String> {
            self.actions.identify_device(address)
        }
        fn disconnect_bluetooth(&self, address: &str) -> Result<String, String> {
            self.actions.disconnect_bluetooth(address)
        }
    }

    impl Service for FakeService {
        fn mqtt_settings(&self) -> MqttSettings {
            self.settings.lock().unwrap().clone()
        }
        fn state(&self) -> Value {
            self.state.lock().unwrap().clone()
        }
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(15);
        while !done() {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn end_to_end_against_a_broker() {
        let broker = Broker::start();
        let dir = temp_dir("e2e");
        let secrets = Secrets::new(Some(dir.clone()));
        let settings = MqttSettings {
            enabled: true,
            host: "127.0.0.1".into(),
            port: broker.port(),
            username: "blueteeth".into(),
            ..MqttSettings::default()
        };
        secrets.set_password(&settings, "s3cret-pass").unwrap();
        // A device forgotten while the service was away, still on the broker.
        broker.retain(
            "blueteeth/device/0123456789abcdef/state",
            b"{\"state\":\"asleep\"}",
        );
        let service = Arc::new(FakeService {
            settings: Mutex::new(settings.clone()),
            state: Mutex::new(state()),
            actions: Fake::default(),
        });
        let status: &'static Mutex<Status> = Box::leak(Box::new(Mutex::new(Status::OFF)));
        let stop = Stop::default();
        let thread = spawn(service.clone(), secrets.clone(), status, stop.clone()).unwrap();

        // Connects with the user and password, and a last will.
        wait_for("connected", || status.lock().unwrap().state == "connected");
        let connect = broker.connect().unwrap();
        assert_eq!(connect.username.as_deref(), Some("blueteeth"));
        assert_eq!(connect.password.as_deref(), Some("s3cret-pass"));
        assert_eq!(
            connect.will,
            Some(("blueteeth/status".into(), b"offline".to_vec(), true))
        );
        assert!(connect
            .client_id
            .starts_with(crate::mqtt::secrets::CLIENT_ID_PREFIX));

        // Availability, state and discovery, retained.
        let id = secrets.id_key().unwrap().device_id("4C:B9:9B:11:2A:01");
        let pad_state = format!("blueteeth/device/{id}/state");
        wait_for("discovery", || {
            broker
                .retained(&format!(
                    "homeassistant/button/roamba_device_{id}/forget/config"
                ))
                .is_some()
        });
        assert_eq!(
            broker.retained("blueteeth/status").as_deref(),
            Some(&b"online"[..])
        );
        let node: Value =
            serde_json::from_slice(&broker.retained("blueteeth/node/N2/state").unwrap()).unwrap();
        assert_eq!(node["status"], "Offline: no Wi-Fi");
        let pad: Value = serde_json::from_slice(&broker.retained(&pad_state).unwrap()).unwrap();
        assert_eq!(
            (pad["room"].as_str(), pad["signal"].as_i64()),
            (Some("Living room"), Some(-52))
        );
        assert!(broker
            .retained("homeassistant/switch/roamba_node_N1/bluetooth/config")
            .is_some());
        // The device left on the broker is cleared.
        wait_for("stale device cleared", || {
            broker
                .retained("blueteeth/device/0123456789abcdef/state")
                .is_none()
        });

        // Commands run through the handlers; retained ones never do.
        broker.send("blueteeth/node/N1/bluetooth/set", b"OFF", false);
        broker.send("blueteeth/node/N1/command", b"restart", true);
        broker.send(
            &format!("blueteeth/device/{id}/command"),
            b"reconnect",
            false,
        );
        wait_for("commands", || service.actions.calls().len() >= 2);
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            service.actions.calls(),
            vec![
                "bluetooth N1 false".to_owned(),
                "reconnect 4C:B9:9B:11:2A:01".to_owned()
            ]
        );
        let result: Value =
            serde_json::from_slice(&broker.last_published("blueteeth/result").unwrap()).unwrap();
        assert_eq!(result["ok"], true);

        // A big signal change goes out at once; a small one then waits.
        let signal = || {
            let pad: Value =
                serde_json::from_slice(&broker.retained(&pad_state).unwrap_or_default())
                    .unwrap_or_default();
            pad["signal"].as_i64()
        };
        service.state.lock().unwrap()["devices"][0]["rssi"] = json!(-60);
        wait_for("big change", || signal() == Some(-60));
        service.state.lock().unwrap()["devices"][0]["rssi"] = json!(-61);
        thread::sleep(Duration::from_millis(1500));
        assert_eq!(signal(), Some(-60));
        service.state.lock().unwrap()["devices"][0]["rssi"] = json!(-70);
        wait_for("signal", || {
            let pad: Value =
                serde_json::from_slice(&broker.retained(&pad_state).unwrap_or_default())
                    .unwrap_or_default();
            pad["signal"] == -70
        });

        // "Pair a device": the scan starts, and the first device in pairing
        // mode it finds is paired.
        broker.send("blueteeth/pairing/command", b"start", false);
        wait_for("auto pair", || {
            service
                .actions
                .calls()
                .iter()
                .any(|c| c.starts_with("pair 11:22:33:44:55:66"))
        });

        // Forget clears the device from Home Assistant.
        broker.send(&format!("blueteeth/device/{id}/command"), b"forget", false);
        wait_for("forgotten", || {
            broker
                .retained(&format!(
                    "homeassistant/button/roamba_device_{id}/forget/config"
                ))
                .is_none()
                && broker.retained(&pad_state).is_none()
        });

        // The password is never in the status, the state or the settings.
        let shown = format!("{:?}", status.lock().unwrap());
        assert!(!shown.contains("s3cret"));
        assert!(!toml::to_string(&settings).unwrap().contains("s3cret"));
        assert!(!broker.all_payloads().contains("s3cret"));

        // A new broker address: the password isn't sent there.
        let second = Broker::start();
        service.settings.lock().unwrap().port = second.port();
        wait_for("second broker", || second.connect().is_some());
        let connect = second.connect().unwrap();
        assert_eq!(connect.password, None);
        assert_eq!(connect.username.as_deref(), Some("blueteeth"));

        // Turning it off says offline first.
        service.settings.lock().unwrap().enabled = false;
        wait_for("offline", || {
            second.retained("blueteeth/status").as_deref() == Some(&b"offline"[..])
        });
        wait_for("off", || status.lock().unwrap().state == "off");
        stop.stop();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commands_still_come_after_a_connection_lost_while_publishing() {
        let broker = Broker::start();
        // Enough nodes that the first round is far more than `CHANNEL` holds.
        let mut state = state();
        let node = state["nodes"][0].clone();
        for n in 0..20 {
            let mut more = node.clone();
            more["serial"] = json!(format!("MORE{n}"));
            state["nodes"].as_array_mut().unwrap().push(more);
        }
        broker.hang_up_after(3);
        let dir = temp_dir("lost-publishing");
        let service = Arc::new(FakeService {
            settings: Mutex::new(MqttSettings {
                enabled: true,
                host: "127.0.0.1".into(),
                port: broker.port(),
                ..MqttSettings::default()
            }),
            state: Mutex::new(state),
            actions: Fake::default(),
        });
        let status: &'static Mutex<Status> = Box::leak(Box::new(Mutex::new(Status::OFF)));
        let stop = Stop::default();
        let secrets = Secrets::new(Some(dir.clone()));
        let thread = spawn(service.clone(), secrets, status, stop.clone()).unwrap();
        wait_for("connected again", || {
            broker.connects() == 2 && status.lock().unwrap().state == "connected"
        });
        wait_for("everything published", || {
            broker.retained("blueteeth/node/MORE19/state").is_some()
        });
        broker.send("blueteeth/node/N1/command", b"identify", false);
        wait_for("the command", || !service.actions.calls().is_empty());
        stop.stop();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_command_runs_as_it_comes_and_isnt_lost_with_the_link() {
        let broker = Broker::start();
        let dir = temp_dir("at-once");
        let service = Arc::new(FakeService {
            settings: Mutex::new(MqttSettings {
                enabled: true,
                host: "127.0.0.1".into(),
                port: broker.port(),
                ..MqttSettings::default()
            }),
            state: Mutex::new(state()),
            actions: Fake::default(),
        });
        let status: &'static Mutex<Status> = Box::leak(Box::new(Mutex::new(Status::OFF)));
        let stop = Stop::default();
        let secrets = Secrets::new(Some(dir.clone()));
        let thread = spawn(service.clone(), secrets, status, stop.clone()).unwrap();
        wait_for("published", || {
            broker.retained("blueteeth/node/N2/state").is_some()
        });
        // The clean-up after connecting is over: only commands come now.
        thread::sleep(CLEANUP);

        // Five in a row, each sent once the one before has run: at the end of
        // each round they would take five seconds.
        let command = "blueteeth/node/N1/command";
        let start = Instant::now();
        for n in 1..=5 {
            broker.send(command, b"identify", false);
            wait_for("the command", || service.actions.calls().len() == n);
        }
        assert!(start.elapsed() < Duration::from_millis(2500));

        broker.send_and_hang_up(command, b"restart");
        wait_for("the last command", || service.actions.calls().len() == 6);
        stop.stop();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_paired_device_is_paired_again_only_when_nothing_new_turns_up() {
        let service = FakeService {
            settings: Mutex::new(MqttSettings::default()),
            state: Mutex::new(Value::Null),
            actions: Fake::default(),
        };
        let start = Instant::now();
        let asked = |snap: &Snapshot, after: Duration| {
            let mut waiting = Some(AutoPair {
                node: None,
                started: start,
            });
            let before = service.actions.calls().len();
            auto_pair(&service, &mut waiting, snap, start + after);
            service.actions.calls().get(before).cloned()
        };
        let mut snap = Snapshot {
            looking: true,
            paired_candidates: vec!["OLD".into()],
            last_automation: None,
            ..Snapshot::default()
        };
        assert_eq!(asked(&snap, Duration::from_secs(1)), None);
        let again = asked(&snap, PAIRED_AFTER).unwrap();
        assert!(again.starts_with("pair OLD"), "{again}");
        // The search was stopped: nothing is paired.
        snap.looking = false;
        assert_eq!(asked(&snap, PAIRED_AFTER), None);
        // A new device goes first, at once.
        snap.looking = true;
        snap.candidates = vec!["NEW".into()];
        let new = asked(&snap, Duration::from_secs(1)).unwrap();
        assert!(new.starts_with("pair NEW"), "{new}");
    }

    #[test]
    fn a_lost_broker_is_retried_and_the_error_shown() {
        // Nothing listens on this port.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let dir = temp_dir("retry");
        let service = Arc::new(FakeService {
            settings: Mutex::new(MqttSettings {
                enabled: true,
                host: "127.0.0.1".into(),
                port,
                ..MqttSettings::default()
            }),
            state: Mutex::new(state()),
            actions: Fake::default(),
        });
        let status: &'static Mutex<Status> = Box::leak(Box::new(Mutex::new(Status::OFF)));
        let stop = Stop::default();
        let thread = spawn(
            service,
            Secrets::new(Some(dir.clone())),
            status,
            stop.clone(),
        )
        .unwrap();
        wait_for("error", || status.lock().unwrap().state == "waiting");
        let shown = status.lock().unwrap().clone();
        assert!(shown.error.unwrap().starts_with("Can't reach the broker"));
        assert_eq!(
            shown.broker.as_deref(),
            Some(format!("127.0.0.1:{port}").as_str())
        );
        stop.stop();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = key();
    }

    #[test]
    fn tls_needs_a_readable_ca_file() {
        let settings = MqttSettings {
            tls: true,
            ca_file: "Z:/no/such/ca.pem".into(),
            ..MqttSettings::default()
        };
        let refused = Session::open(&settings, None, &key()).err().unwrap();
        assert!(refused.starts_with("TLS: can't read the CA file"));
    }

    #[test]
    fn the_outbox_keeps_only_the_newest_per_topic() {
        let mut outbox = Outbox::default();
        outbox.push("a", b"1".to_vec(), true, QoS::AtLeastOnce);
        outbox.push("b", b"1".to_vec(), true, QoS::AtLeastOnce);
        outbox.push("a", b"2".to_vec(), true, QoS::AtLeastOnce);
        outbox.push("bad/+", b"x".to_vec(), true, QoS::AtLeastOnce);
        assert_eq!(
            outbox.order,
            VecDeque::from(["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(outbox.items["a"].0, b"2");
    }
}
