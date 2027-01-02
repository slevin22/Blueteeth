use super::super::commands::tests::Fake;
use super::super::fake_broker::Broker;
use super::super::secrets::tests::temp_dir;
use super::super::snapshot::tests::{key, state};
use super::*;
use std::path::PathBuf;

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
    let until = Instant::now() + Duration::from_secs(30);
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
    // And a node that was removed.
    broker.retain("blueteeth/node/GONE1/state", b"{}");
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
        let pad: Value = serde_json::from_slice(&broker.retained(&pad_state).unwrap_or_default())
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
        let pad: Value = serde_json::from_slice(&broker.retained(&pad_state).unwrap_or_default())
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

    wait_for("the removed node gone", || {
        broker.retained("blueteeth/node/GONE1/state").is_none()
    });
    assert!(broker.retained("blueteeth/node/N2/state").is_some());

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

const COMMAND: &str = "blueteeth/node/N1/command";

/// The service connected to `broker`, until dropped.
struct Connected {
    service: Arc<FakeService>,
    dir: PathBuf,
    stop: Stop,
    thread: Option<thread::JoinHandle<()>>,
}

impl Connected {
    /// `dir` holds the id key: the same one is the same client to the broker.
    fn start(broker: &Broker, dir: PathBuf) -> Self {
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
            broker.last_published("blueteeth/node/N2/state").is_some()
                && status.lock().unwrap().state == "connected"
        });
        Self {
            service,
            dir,
            stop,
            thread: Some(thread),
        }
    }

    /// Gives a command and waits until it has run: what came before it has
    /// run too, then. Answers how many have.
    fn runs(&self, broker: &Broker) -> usize {
        let before = self.service.actions.calls().len();
        broker.send_surely(COMMAND, b"identify", true);
        wait_for("the command", || {
            self.service.actions.calls().len() > before
        });
        self.service.actions.calls().len()
    }

    fn stop(mut self) -> PathBuf {
        self.stop.stop();
        self.thread.take().unwrap().join().unwrap();
        self.dir.clone()
    }
}

#[test]
fn a_command_the_link_was_lost_under_runs_once_its_back() {
    let broker = Broker::start();
    let connected = Connected::start(&broker, temp_dir("lost-under"));
    assert_eq!(connected.runs(&broker), 1);
    broker.send_surely(COMMAND, b"restart", false); // never got here
    broker.hang_up();
    wait_for("the lost command", || {
        connected.service.actions.calls().len() == 2
    });
    assert_eq!(connected.runs(&broker), 3);
    let _ = std::fs::remove_dir_all(connected.stop());
}

#[test]
fn a_command_sent_again_after_a_lost_link_doesnt_run_twice() {
    let broker = Broker::start();
    let connected = Connected::start(&broker, temp_dir("sent-again"));
    broker.deaf(true);
    assert_eq!(connected.runs(&broker), 1);
    broker.hang_up();
    wait_for("connected again", || broker.connects() == 2);
    broker.deaf(false);
    assert_eq!(connected.runs(&broker), 2, "the first isn't run again");
    let _ = std::fs::remove_dir_all(connected.stop());
}

#[test]
fn commands_kept_from_before_the_service_started_never_run() {
    let broker = Broker::start();
    let connected = Connected::start(&broker, temp_dir("kept-before"));
    let id = broker.connect().unwrap().client_id;
    let dir = connected.stop();
    broker.send_surely(COMMAND, b"restart", false); // stopped: kept for nobody
    broker.keep_session(&id, COMMAND); // as after a crash
    broker.send_surely(COMMAND, b"restart", false);

    let connected = Connected::start(&broker, dir);
    assert_eq!(connected.runs(&broker), 1, "only the new one");
    let _ = std::fs::remove_dir_all(connected.stop());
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
