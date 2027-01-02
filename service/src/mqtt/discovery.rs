//! Home Assistant MQTT discovery (docs/mqtt.md): one retained config per
//! entity, `<prefix>/<component>/<object>/<key>/config`, where `<object>`
//! is `roamba_hub_<id>`, `roamba_node_<serial>` or `roamba_device_<id>`
//! ([`OBJECT_PREFIX`]: the old name, kept so Home Assistant keeps its entities).
//!
//! - **The hub** ("Blueteeth"; Connected through names the server): looking for devices, and
//!   the buttons Pair a device and Stop pairing.
//! - **Each node** ("Living room node", in the area of its room): online,
//!   status, room, link, firmware, devices connected, the Bluetooth switch,
//!   and buttons Restart, Identify and Pair a device here.
//! - **Each device** (by the name the window shows): connected, state,
//!   room, signal, battery, player now, playing on now, the selects Player
//!   and Plays on (its settings, changed from Home Assistant as in the
//!   window), and buttons Reconnect, Reconnect Bluetooth, Identify (a short
//!   rumble) and Forget. Its State shows an icon of what it is.
//!
//! Restart and Forget are buttons, never switches: each press sends its own
//! word (`restart`, `forget`), which nothing else sends. Every entity is
//! available while `<base>/status` is `online` (the service's last will
//! sets it `offline`). A forgotten device's configs are cleared (empty
//! retained payloads), which removes it from Home Assistant.

// =============================================================================
// Imports
// =============================================================================

use serde_json::{json, Map, Value};

use super::snapshot::{DeviceView, NodeView, PLAYER_CHOICES};
use super::topics::{Topics, OFFLINE, ONLINE};

// =============================================================================
// Constants
// =============================================================================

/// The service's version, for Home Assistant's device page.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Commands are sent until they have been received: with Home Assistant's
/// usual 0, one is lost if the link is just then.
const COMMAND_QOS: u8 = 1;

/// `{{ … }}` turning a JSON boolean (or null) into `ON`, `OFF` or `None`
/// (unknown).
fn on_off(field: &str) -> String {
    format!(
        "{{% if value_json.{field} is none %}}None{{% elif value_json.{field} %}}ON{{% else %}}OFF{{% endif %}}"
    )
}

/// The entities of this computer: component and key.
pub const HUB_ENTITIES: &[(&str, &str)] = &[
    ("binary_sensor", "looking"),
    ("sensor", "connected_through"),
    ("sensor", "last_automation"),
    ("button", "pair"),
    ("button", "stop_pairing"),
];

/// The entities of a node.
pub const NODE_ENTITIES: &[(&str, &str)] = &[
    ("binary_sensor", "online"),
    ("sensor", "status"),
    ("sensor", "room"),
    ("sensor", "link"),
    ("sensor", "firmware"),
    ("sensor", "devices"),
    ("sensor", "server"),
    ("switch", "bluetooth"),
    ("button", "restart"),
    ("button", "identify"),
    ("button", "pair"),
];

/// The entities of a device.
pub const DEVICE_ENTITIES: &[(&str, &str)] = &[
    ("binary_sensor", "connected"),
    ("sensor", "state"),
    ("sensor", "room"),
    ("sensor", "signal"),
    ("sensor", "battery"),
    ("sensor", "player"),
    ("sensor", "plays_on"),
    ("sensor", "color"),
    ("select", "player_choice"),
    ("select", "plays_on_choice"),
    ("sensor", "server"),
    ("button", "reconnect"),
    ("button", "reconnect_bluetooth"),
    ("button", "disconnect_bluetooth"),
    ("button", "identify"),
    ("button", "forget"),
];

// =============================================================================
// Public API
// =============================================================================

/// What every object id (and so every `unique_id`) starts with. It is the
/// project's old name, kept on purpose (docs/rename.md): Home Assistant
/// knows the entities by these ids, and new ones would duplicate them.
pub const OBJECT_PREFIX: &str = "roamba";

/// Home Assistant's object id for this computer.
#[must_use]
pub fn hub_object(hub_id: &str) -> String {
    format!("{OBJECT_PREFIX}_hub_{hub_id}")
}

/// Home Assistant's object id for a node.
#[must_use]
pub fn node_object(serial: &str) -> String {
    format!("{OBJECT_PREFIX}_node_{serial}")
}

/// Home Assistant's object id for a device.
#[must_use]
pub fn device_object(id: &str) -> String {
    format!("{OBJECT_PREFIX}_device_{id}")
}

/// The config topic of one entity.
#[must_use]
pub fn config_topic(topics: &Topics, component: &str, object: &str, key: &str) -> String {
    format!("{}/{component}/{object}/{key}/config", topics.prefix())
}

/// Every config topic of an object with these entities (to clear them).
#[must_use]
pub fn config_topics(topics: &Topics, object: &str, entities: &[(&str, &str)]) -> Vec<String> {
    entities
        .iter()
        .map(|(component, key)| config_topic(topics, component, object, key))
        .collect()
}

/// This computer's configs: `(topic, config)`.
#[must_use]
pub fn hub(topics: &Topics, hub_id: &str) -> Vec<(String, Value)> {
    let object = hub_object(hub_id);
    let device = json!({
        "identifiers": [object],
        // One name whichever server is connected (owner, 2026-12-17); the
        // "Connected through" sensor says which.
        "name": "Blueteeth",
        "manufacturer": "Blueteeth",
        "model": "Blueteeth service",
        "sw_version": VERSION,
    });
    let state = topics.hub_state();
    let command = topics.pairing_command();
    let entities = vec![
        (
            "binary_sensor",
            "looking",
            json!({
                "name": "Looking for devices",
                "state_topic": state,
                "value_template": on_off("looking"),
                "device_class": "running",
                "icon": "mdi:bluetooth-audio",
            }),
        ),
        (
            "sensor",
            "connected_through",
            json!({
                "name": "Connected through",
                "state_topic": state,
                "value_template": "{{ value_json.computer }}",
                "icon": "mdi:server-network",
            }),
        ),
        (
            "sensor",
            "last_automation",
            json!({
                "name": "Last automation",
                "state_topic": state,
                "value_template": "{{ value_json.last_automation }}",
                "json_attributes_topic": state,
                "json_attributes_template":
                    "{{ {'did': value_json.last_automation_did} | tojson }}",
                "icon": "mdi:robot",
            }),
        ),
        (
            "button",
            "pair",
            json!({
                "name": "Pair a device",
                "command_topic": command,
                "payload_press": "start",
                "icon": "mdi:bluetooth-connect",
            }),
        ),
        (
            "button",
            "stop_pairing",
            json!({
                "name": "Stop pairing",
                "command_topic": command,
                "payload_press": "stop",
                "icon": "mdi:bluetooth-off",
            }),
        ),
    ];
    finish(topics, &object, &device, entities)
}

/// A node's configs.
#[must_use]
pub fn node(topics: &Topics, hub_id: &str, node: &NodeView) -> Vec<(String, Value)> {
    let object = node_object(&node.serial);
    let mut device = json!({
        "identifiers": [object],
        "name": format!("{} node", node.name),
        "manufacturer": "Blueteeth",
        "model": "Blueteeth node",
        "serial_number": node.serial,
        "suggested_area": node.room,
        "via_device": hub_object(hub_id),
    });
    if let Some(firmware) = &node.firmware {
        device["sw_version"] = json!(firmware);
    }
    let state = topics.node_state(&node.serial);
    let command = topics.node_command(&node.serial);
    let sensor = |name: &str, field: &str, icon: &str| {
        json!({
            "name": name,
            "state_topic": state,
            "value_template": format!("{{{{ value_json.{field} }}}}"),
            "icon": icon,
        })
    };
    let button = |name: &str, payload: &str, icon: &str| {
        json!({
            "name": name,
            "command_topic": command,
            "payload_press": payload,
            "icon": icon,
        })
    };
    let mut firmware = sensor("Firmware", "firmware", "mdi:chip");
    firmware["entity_category"] = json!("diagnostic");
    let mut link = sensor("Link", "link", "mdi:lan-connect");
    link["entity_category"] = json!("diagnostic");
    let mut devices = sensor("Devices connected", "devices", "mdi:gamepad-variant");
    devices["state_class"] = json!("measurement");
    let mut restart = button("Restart", "restart", "mdi:restart");
    restart["device_class"] = json!("restart");
    restart["entity_category"] = json!("config");
    let mut identify = button("Identify", "identify", "mdi:led-on");
    identify["device_class"] = json!("identify");
    identify["entity_category"] = json!("diagnostic");
    let entities = vec![
        (
            "binary_sensor",
            "online",
            json!({
                "name": "Online",
                "state_topic": state,
                "value_template": on_off("online"),
                "device_class": "connectivity",
            }),
        ),
        (
            "sensor",
            "status",
            sensor("Status", "status", "mdi:access-point-network"),
        ),
        ("sensor", "room", sensor("Room", "room", "mdi:map-marker")),
        ("sensor", "link", link),
        ("sensor", "firmware", firmware),
        ("sensor", "devices", devices),
        (
            "sensor",
            "server",
            sensor("Server", "server", "mdi:server-network"),
        ),
        (
            "switch",
            "bluetooth",
            json!({
                "name": "Bluetooth",
                "state_topic": state,
                "value_template": on_off("bluetooth"),
                "command_topic": topics.node_bluetooth(&node.serial),
                "payload_on": "ON",
                "payload_off": "OFF",
                "state_on": "ON",
                "state_off": "OFF",
                "icon": "mdi:bluetooth",
            }),
        ),
        ("button", "restart", restart),
        ("button", "identify", identify),
        (
            "button",
            "pair",
            button("Pair a device here", "pair", "mdi:bluetooth-connect"),
        ),
    ];
    finish(topics, &object, &device, entities)
}

/// A device's configs.
#[must_use]
pub fn device(
    topics: &Topics,
    hub_id: &str,
    device: &DeviceView,
    plays_on_choices: &[String],
) -> Vec<(String, Value)> {
    let object = device_object(&device.id);
    let mut ha_device = json!({
        "identifiers": [object],
        "name": device.name,
        "manufacturer": "Blueteeth",
        "model": if device.model.is_empty() { "Bluetooth device" } else { device.model.as_str() },
        "via_device": hub_object(hub_id),
    });
    if let Some(kind) = device.bluetooth {
        ha_device["hw_version"] = json!(kind);
    }
    let state = topics.device_state(&device.id);
    let command = topics.device_command(&device.id);
    let sensor = |name: &str, field: &str, icon: &str| {
        json!({
            "name": name,
            "state_topic": state,
            "value_template": format!("{{{{ value_json.{field} }}}}"),
            "icon": icon,
        })
    };
    let button = |name: &str, payload: &str, icon: &str| {
        json!({
            "name": name,
            "command_topic": command,
            "payload_press": payload,
            "icon": icon,
        })
    };
    let mut signal = sensor("Signal", "signal", "mdi:signal");
    signal["device_class"] = json!("signal_strength");
    signal["unit_of_measurement"] = json!("dBm");
    signal["state_class"] = json!("measurement");
    let mut battery = sensor("Battery", "battery", "mdi:battery");
    battery["device_class"] = json!("battery");
    battery["unit_of_measurement"] = json!("%");
    battery["state_class"] = json!("measurement");
    // What it is, shown on its main entity, with its icon and colour as
    // attributes for cards that colour by them.
    let mut status = sensor("State", "state", device.icon);
    status["json_attributes_topic"] = json!(state);
    status["json_attributes_template"] =
        json!("{{ {'icon': value_json.icon, 'color': value_json.color} | tojson }}");
    status["value_template"] = json!("{{ value_json.state | capitalize }}");
    let mut forget = button("Forget", "forget", "mdi:link-off");
    forget["entity_category"] = json!("config");
    let entities = vec![
        (
            "binary_sensor",
            "connected",
            json!({
                "name": "Connected",
                "state_topic": state,
                "value_template": on_off("connected"),
                "device_class": "connectivity",
            }),
        ),
        ("sensor", "state", status),
        ("sensor", "room", sensor("Room", "room", "mdi:map-marker")),
        ("sensor", "signal", signal),
        ("sensor", "battery", battery),
        (
            "sensor",
            "player",
            sensor("Player now", "player", "mdi:numeric"),
        ),
        (
            "sensor",
            "plays_on",
            sensor("Playing on now", "plays_on", "mdi:monitor"),
        ),
        ("sensor", "color", sensor("Colour", "color", "mdi:palette")),
        (
            "select",
            "player_choice",
            json!({
                "name": "Player",
                "state_topic": state,
                "value_template": "{{ value_json.player_choice }}",
                "command_topic": topics.device_player_set(&device.id),
                "options": PLAYER_CHOICES,
                "icon": "mdi:numeric",
            }),
        ),
        (
            "select",
            "plays_on_choice",
            json!({
                "name": "Plays on",
                "state_topic": state,
                "value_template": "{{ value_json.plays_on_choice }}",
                "command_topic": topics.device_plays_on_set(&device.id),
                "options": plays_on_choices,
                "icon": "mdi:monitor",
            }),
        ),
        (
            "sensor",
            "server",
            sensor("Server", "server", "mdi:server-network"),
        ),
        (
            "button",
            "reconnect",
            button("Replug in Windows", "reconnect", "mdi:usb"),
        ),
        (
            "button",
            "reconnect_bluetooth",
            button(
                "Reconnect Bluetooth",
                "reconnect_bluetooth",
                "mdi:bluetooth-connect",
            ),
        ),
        (
            "button",
            "disconnect_bluetooth",
            button(
                "Disconnect Bluetooth",
                "disconnect_bluetooth",
                "mdi:bluetooth-off",
            ),
        ),
        (
            "button",
            "identify",
            button("Identify", "identify", "mdi:vibrate"),
        ),
        ("button", "forget", forget),
    ];
    finish(topics, &object, &ha_device, entities)
}

// =============================================================================
// Helpers
// =============================================================================

/// Adds what every entity has (unique id, device, availability, origin)
/// and the topic.
fn finish(
    topics: &Topics,
    object: &str,
    device: &Value,
    entities: Vec<(&str, &str, Value)>,
) -> Vec<(String, Value)> {
    entities
        .into_iter()
        .map(|(component, key, mut config)| {
            if let Some(map) = config.as_object_mut() {
                let mut extra = Map::new();
                extra.insert("unique_id".into(), json!(format!("{object}_{key}")));
                extra.insert("device".into(), device.clone());
                extra.insert("availability_topic".into(), json!(topics.status()));
                extra.insert("payload_available".into(), json!(ONLINE));
                extra.insert("payload_not_available".into(), json!(OFFLINE));
                extra.insert(
                    "origin".into(),
                    json!({ "name": "Blueteeth", "sw_version": VERSION }),
                );
                if map.contains_key("command_topic") {
                    extra.insert("qos".into(), json!(COMMAND_QOS));
                }
                map.extend(extra);
            }
            (config_topic(topics, component, object, key), config)
        })
        .collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::super::snapshot::tests::{key, state};
    use super::super::snapshot::Snapshot;
    use super::super::MqttSettings;
    use super::*;

    fn topics() -> Topics {
        Topics::new(&MqttSettings::default())
    }

    fn by_key<'a>(configs: &'a [(String, Value)], suffix: &str) -> &'a Value {
        &configs
            .iter()
            .find(|(t, _)| t.ends_with(suffix))
            .unwrap_or_else(|| panic!("no {suffix}"))
            .1
    }

    #[test]
    fn a_node_is_one_home_assistant_device_in_its_room() {
        let snap = Snapshot::from_state(&state(), &key());
        let configs = node(&topics(), "hub1", snap.node("N1").unwrap());
        assert_eq!(configs.len(), NODE_ENTITIES.len());
        let topics_listed = config_topics(&topics(), "roamba_node_N1", NODE_ENTITIES);
        for (topic, config) in &configs {
            assert!(topics_listed.contains(topic), "{topic}");
            assert_eq!(config["device"]["identifiers"][0], "roamba_node_N1");
            assert_eq!(config["device"]["name"], "Living room node");
            assert_eq!(config["device"]["suggested_area"], "Living room");
            assert_eq!(config["device"]["via_device"], "roamba_hub_hub1");
            assert_eq!(config["availability_topic"], "blueteeth/status");
            assert!(config["unique_id"]
                .as_str()
                .unwrap()
                .starts_with("roamba_node_N1_"));
        }
        let switch = by_key(&configs, "switch/roamba_node_N1/bluetooth/config");
        assert_eq!(switch["command_topic"], "blueteeth/node/N1/bluetooth/set");
        assert_eq!(switch["state_topic"], "blueteeth/node/N1/state");
        assert_eq!(switch["qos"], 1, "a lost link doesn't lose the command");
        let restart = by_key(&configs, "button/roamba_node_N1/restart/config");
        assert_eq!(restart["payload_press"], "restart");
        assert_eq!(restart["command_topic"], "blueteeth/node/N1/command");
        let online = by_key(&configs, "binary_sensor/roamba_node_N1/online/config");
        assert_eq!(online["device_class"], "connectivity");
        assert_eq!(
            by_key(&configs, "sensor/roamba_node_N1/firmware/config")["device"]["sw_version"],
            "0.11.1"
        );
    }

    #[test]
    fn a_device_has_sensors_and_buttons_and_no_address() {
        let snap = Snapshot::from_state(&state(), &key());
        let pad = &snap.devices[0];
        let configs = device(&topics(), "hub1", pad, &snap.plays_on_choices());
        assert_eq!(configs.len(), DEVICE_ENTITIES.len());
        let player = by_key(&configs, "/player_choice/config");
        assert!(player["command_topic"]
            .as_str()
            .unwrap()
            .ends_with("/player/set"));
        assert_eq!(player["options"][0], "Auto");
        let plays_on = by_key(&configs, "/plays_on_choice/config");
        assert_eq!(
            plays_on["options"],
            json!(["Default (GAMING-PC)", "GAMING-PC"])
        );
        assert_eq!(
            plays_on["value_template"],
            "{{ value_json.plays_on_choice }}"
        );
        assert!(!serde_json::to_string(&configs).unwrap().contains("This PC"));
        let object = format!("roamba_device_{}", pad.id);
        assert_eq!(
            configs.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>(),
            config_topics(&topics(), &object, DEVICE_ENTITIES)
        );
        let signal = by_key(&configs, "/signal/config");
        assert_eq!(signal["unit_of_measurement"], "dBm");
        assert_eq!(signal["device_class"], "signal_strength");
        let battery = by_key(&configs, "/battery/config");
        assert_eq!(battery["device_class"], "battery");
        let forget = by_key(&configs, "/forget/config");
        assert_eq!(forget["payload_press"], "forget");
        assert!(forget.get("payload_on").is_none(), "a button, not a switch");
        assert_eq!(
            by_key(&configs, "/connected/config")["device"]["name"],
            "Ana's DualSense"
        );
        assert_eq!(
            by_key(&configs, "/connected/config")["device"]["hw_version"],
            "Classic Bluetooth"
        );
        let all =
            serde_json::to_string(&configs.iter().map(|(_, c)| c).collect::<Vec<_>>()).unwrap();
        assert!(!all.contains("4C:B9:9B") && !all.to_ascii_uppercase().contains("4CB99B"));
    }

    #[test]
    fn this_computer_has_the_pairing_buttons() {
        let configs = hub(&topics(), "hub1");
        assert_eq!(configs.len(), HUB_ENTITIES.len());
        let pair = by_key(&configs, "button/roamba_hub_hub1/pair/config");
        assert_eq!(pair["command_topic"], "blueteeth/pairing/command");
        assert_eq!(pair["payload_press"], "start");
        assert_eq!(
            pair["device"]["name"], "Blueteeth",
            "the same whichever server connects"
        );
        let through = by_key(&configs, "sensor/roamba_hub_hub1/connected_through/config");
        assert_eq!(through["value_template"], "{{ value_json.computer }}");
        assert_eq!(
            by_key(&configs, "/stop_pairing/config")["payload_press"],
            "stop"
        );
    }

    #[test]
    fn on_off_templates_handle_unknown() {
        assert_eq!(
            on_off("bluetooth"),
            "{% if value_json.bluetooth is none %}None{% elif value_json.bluetooth %}ON{% else %}OFF{% endif %}"
        );
    }
}
