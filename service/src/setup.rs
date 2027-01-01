//! `blueteeth-setup`: the setup steps the window offers only on its own PC,
//! as commands, for a server without a desktop (docs/headless.md).
//!
//! It asks the running service over the window's API on `127.0.0.1`, with
//! the window token, as the tray does: the service makes the same checks,
//! and nothing here writes its files. The token is readable by everyone
//! signed in to this PC, and the service sees whose program asks: an
//! administrator (on Linux, a member of `sudo` or `wheel`) needs no `sudo`.
//! Run as root or elevated, it uses the administrators' token instead,
//! which only they can read.
//!
//! [`parse`] reads the command line and [`run`] carries it out through an
//! [`Api`], so both are tested without a service; [`Service`] is the real one.

// =============================================================================
// Imports
// =============================================================================

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::subnets::Subnet;
use crate::web::http::DEFAULT_PORT;
use crate::web::lan::{role_refusal, Role};
use crate::web::token;

// =============================================================================
// Constants
// =============================================================================

/// How to use it.
pub const USAGE: &str = "\
usage: blueteeth-setup COMMAND

  status                    this server, its cluster and phone access
  join CODE SERVER          join the cluster of SERVER (its name or address);
                            CODE is from its window: Network, Add a server
  add-server                show a code for another server to join this one
  phone-access on|off       open this server's window to your network (HTTPS)
  allow-subnet SUBNET       also let devices from another subnet connect, such
                            as 192.168.2.0/24 (only this server's own are
                            let in without)
  sign-in-code              show a code to sign in from a browser
  play-devices on|off       in a cluster: whether devices can play on this
                            server; off for one that nobody plays on
  window                    an address that opens the window with full
                            control, for when it only opens a limited one

These are for administrators of this PC. On Linux those are the members of
the group sudo or wheel; anyone else runs them with sudo.

join takes the cluster's settings in place of this server's own. If this
server has paired devices, it asks for --replace first.
";

/// Where the Linux system service writes the token (its unit's
/// `RuntimeDirectory`).
const SERVICE_DIR: &str = "/run/blueteeth-window";
/// Where that service keeps the administrators' token (its
/// `StateDirectory`).
const SERVICE_STATE: &str = "/var/lib/blueteeth";
/// The token's file name.
const TOKEN_FILE: &str = "window-token";
/// Joining looks the name up and talks to the other server, each with its
/// own time limits; this only ends a request that hangs.
const TIMEOUT: Duration = Duration::from_secs(60);
/// The network listener follows its setting within a second or so; making
/// its first certificate can take longer.
const LISTEN_WAIT: Duration = Duration::from_secs(15);
const LISTEN_POLL: Duration = Duration::from_millis(500);

// =============================================================================
// Types
// =============================================================================

/// What was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `--help`.
    Help,
    /// `status`.
    Status,
    /// `join`.
    Join {
        /// The code the other server shows.
        code: String,
        /// Its name or address.
        server: String,
        /// Go on although this server has paired devices.
        replace: bool,
    },
    /// `add-server`.
    AddServer,
    /// `phone-access`.
    PhoneAccess(bool),
    /// `allow-subnet`.
    AllowSubnet(Subnet),
    /// `sign-in-code`.
    SignInCode,
    /// `play-devices`.
    PlayDevices(bool),
    /// `window`.
    Window,
}

/// The service, as [`run`] asks it.
pub trait Api {
    /// The answer to `method` on `path` with `body`.
    ///
    /// # Errors
    /// Why not, in words for the person: the service's own when it refused.
    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String>;

    /// The window's address with the administrators' token; `None` if this
    /// account can't read that.
    fn full_window(&self) -> Option<String> {
        None
    }
}

/// The service running on this PC.
pub struct Service {
    agent: ureq::Agent,
    token: String,
    /// Whether `token` is the administrators'.
    full: bool,
    port: u16,
}

// =============================================================================
// Public API
// =============================================================================

/// The command in `args` (without the program's name); `None` if it isn't
/// one.
#[must_use]
pub fn parse(args: &[String]) -> Option<Command> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["help" | "-h" | "--help"] => Some(Command::Help),
        ["status"] => Some(Command::Status),
        ["join", rest @ ..] => {
            let replace = rest.contains(&"--replace");
            let words: Vec<&str> = rest
                .iter()
                .filter(|w| **w != "--replace")
                .copied()
                .collect();
            match words.as_slice() {
                [code, server] if !code.starts_with('-') && !server.starts_with('-') => {
                    Some(Command::Join {
                        code: (*code).to_owned(),
                        server: (*server).to_owned(),
                        replace,
                    })
                }
                _ => None,
            }
        }
        ["add-server"] => Some(Command::AddServer),
        ["phone-access", "on"] => Some(Command::PhoneAccess(true)),
        ["phone-access", "off"] => Some(Command::PhoneAccess(false)),
        ["play-devices", "on"] => Some(Command::PlayDevices(true)),
        ["play-devices", "off"] => Some(Command::PlayDevices(false)),
        ["allow-subnet", subnet] => subnet.parse().ok().map(Command::AllowSubnet),
        ["sign-in-code"] => Some(Command::SignInCode),
        ["window"] => Some(Command::Window),
        _ => None,
    }
}

/// Carries out `command`; the text to show.
///
/// # Errors
/// Why it couldn't, in words for the person.
pub fn run(command: &Command, api: &dyn Api) -> Result<String, String> {
    match command {
        Command::Help => Ok(USAGE.to_owned()),
        Command::Status => Ok(status_text(&state(api)?)),
        Command::Join {
            code,
            server,
            replace,
        } => join(api, code, server, *replace),
        Command::AddServer => add_server(api),
        Command::PhoneAccess(on) => phone_access(api, *on),
        Command::AllowSubnet(subnet) => allow_subnet(api, *subnet),
        Command::SignInCode => sign_in_code(api),
        Command::PlayDevices(on) => play_devices(api, *on),
        Command::Window => api
            .full_window()
            .map(|url| {
                format!(
                    "Open this address in a browser on this PC. It gives full control of \
                     Blueteeth\nuntil the service starts again, so don't pass it on:\n  {url}\n"
                )
            })
            .ok_or_else(|| format!("Only for an administrator. {AS_ADMINISTRATOR}")),
    }
}

impl Service {
    /// The service running on this PC, by the token and port files it wrote
    /// when it started.
    ///
    /// # Errors
    /// If there is no token to read: the service isn't running.
    pub fn find() -> Result<Self, String> {
        let from_unit = std::env::var_os(token::SHARED_DIR_VAR).is_some();
        let paths = [
            (!from_unit).then(|| Path::new(SERVICE_DIR).join(TOKEN_FILE)),
            token::default_path(),
        ];
        let path = newest(paths.into_iter().flatten()).ok_or_else(not_running)?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("Can't read {}: {e}", path.display()))?;
        let everyone = text.trim().to_owned();
        if everyone.is_empty() {
            return Err(not_running());
        }
        let administrators = if path == Path::new(SERVICE_DIR).join(TOKEN_FILE) {
            Some(Path::new(SERVICE_STATE).join(token::ADMIN_FILE))
        } else if token::is_shared() {
            token::admin_path()
        } else {
            Some(path.with_file_name(token::ADMIN_FILE))
        };
        let administrators = administrators
            .and_then(|file| std::fs::read_to_string(file).ok())
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        let full = administrators.is_some();
        let token = administrators.unwrap_or(everyone);
        let port = std::fs::read_to_string(token::port_path(&path))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(DEFAULT_PORT);
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .proxy(None) // never send localhost traffic through a proxy
            .http_status_as_error(false) // the answer says why
            .build()
            .into();
        Ok(Self {
            agent,
            token,
            full,
            port,
        })
    }
}

impl Api for Service {
    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("http://127.0.0.1:{}{path}", self.port))
            .header("X-Blueteeth-Token", &self.token)
            .header("Content-Type", "application/json")
            .body(body.map_or_else(String::new, Value::to_string))
            .map_err(|e| e.to_string())?;
        let mut response = self.agent.run(request).map_err(|e| match e {
            ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                not_running()
            }
            e => format!("The Blueteeth service didn't answer: {e}"),
        })?;
        let ok = response.status().is_success();
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("The Blueteeth service's answer broke off: {e}"))?;
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if ok {
            return Ok(value);
        }
        let limited = role_refusal(Role::Limited);
        if value["error"] == limited {
            return Err(format!("{limited} {AS_ADMINISTRATOR}"));
        }
        Err(value["error"].as_str().map_or_else(
            || format!("The Blueteeth service answered HTTP {status}"),
            str::to_owned,
        ))
    }

    fn full_window(&self) -> Option<String> {
        self.full
            .then(|| format!("http://127.0.0.1:{}/#t={}", self.port, self.token))
    }
}

// =============================================================================
// Helpers
// =============================================================================

/// What to do about a refusal.
const AS_ADMINISTRATOR: &str = if cfg!(windows) {
    "Run this from a terminal opened with \u{201c}Run as administrator\u{201d}."
} else {
    "Run this with sudo."
};

fn not_running() -> String {
    "The Blueteeth service isn't running. Start it with: sudo systemctl start blueteeth".to_owned()
}

/// Of `paths`, the file written last: the service running now wrote its
/// token when it started.
fn newest(paths: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    paths
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, p)| p)
}

fn state(api: &dyn Api) -> Result<Value, String> {
    api.ask("GET", "/api/v1/state", None)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("unknown")
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn in_cluster(state: &Value) -> bool {
    state["computers"]["cluster"]["in_cluster"] == true
}

fn minutes(seconds: &Value) -> u64 {
    seconds.as_u64().unwrap_or(0).div_ceil(60)
}

/// The addresses of the window for other devices, and the fingerprint to
/// compare with the browser's warning.
fn addresses(lan: &Value) -> String {
    let mut out = String::new();
    for url in items(&lan["urls"]) {
        let _ = writeln!(out, "  {}", text(url));
    }
    if let Some(fingerprint) = lan["fingerprint"].as_str() {
        let _ = writeln!(
            out,
            "The browser warns about the certificate the first time. Go on only if its\n\
             SHA-256 fingerprint is:\n  {fingerprint}"
        );
    }
    out
}

fn status_text(state: &Value) -> String {
    let service = &state["service"];
    let mut out = format!(
        "{}: Blueteeth {}, {}\n",
        text(&state["computers"]["this"]["name"]),
        text(&service["version"]),
        text(&service["role"]),
    );
    if in_cluster(state) {
        out.push_str("Cluster:\n");
        for member in items(&state["computers"]["cluster"]["members"]) {
            let link = match text(&member["state"]) {
                "this" => "this server",
                "away" => "offline",
                "not_linked" => "not linked",
                other => other,
            };
            let idle = if member["plays_devices"] == false {
                ", plays no devices"
            } else {
                ""
            };
            let _ = writeln!(out, "  {}: {link}{idle}", text(&member["name"]));
        }
    } else {
        out.push_str("Cluster: none\n");
    }
    let lan = &state["lan"];
    if lan["running"] == true {
        out.push_str("Phone access: on\n");
        out.push_str(&addresses(lan));
    } else if let Some(error) = lan["error"].as_str() {
        let _ = writeln!(out, "Phone access: not working: {error}");
    } else {
        out.push_str(if lan["on"] == true {
            "Phone access: starting\n"
        } else {
            "Phone access: off\n"
        });
    }
    out
}

fn join(api: &dyn Api, code: &str, server: &str, replace: bool) -> Result<String, String> {
    let paired = items(&state(api)?["devices"]).len();
    if paired > 0 && !replace {
        return Err(format!(
            "This server has {paired} device(s) of its own. Joining takes the cluster's settings and\n\
             Bluetooth address, so they may need pairing again. To join all the same, add --replace"
        ));
    }
    let joined = api.ask(
        "POST",
        "/api/v1/computers",
        Some(&json!({ "code": code, "address": server })),
    )?;
    Ok(format!(
        "Joined the cluster through {}. You can manage this server from the window of any\n\
         server in the cluster now.\n",
        text(&joined["name"])
    ))
}

fn add_server(api: &dyn Api) -> Result<String, String> {
    let name = state(api)?["computers"]["this"]["name"].clone();
    let open = api.ask("POST", "/api/v1/computers/join-code", None)?;
    let code = text(&open["code"]);
    let address = open["address"]
        .as_str()
        .map_or_else(String::new, |a| format!(", or its address, {a}"));
    Ok(format!(
        "Join code, for {} minutes and one server:\n  {code}\n\
         On the other server, open Network, Join a cluster, and type the code and this\n\
         server's name, {}{address}. Without a desktop, run there:\n  \
         blueteeth-setup join {code} {}\n",
        minutes(&open["expires_s"]),
        text(&name),
        open["address"].as_str().unwrap_or_else(|| text(&name)),
    ))
}

/// Sets this server's own `network` setting: others of a cluster keep theirs.
fn set_network(api: &dyn Api, field: &str, value: &Value) -> Result<(), String> {
    if in_cluster(&state(api)?) {
        let path = format!("network/{field}");
        let own = json!({ "server": "this", "path": path, "value": value });
        api.ask("POST", "/api/v1/computers/settings", Some(&own))?;
    } else {
        let patch = json!({ "network": { field: value } });
        api.ask("PATCH", "/api/v1/settings", Some(&patch))?;
    }
    Ok(())
}

fn allow_subnet(api: &dyn Api, subnet: Subnet) -> Result<String, String> {
    let settings = api.ask("GET", "/api/v1/settings", None)?;
    let mut allowed = items(&settings["network"]["allow_subnets"]).to_vec();
    if !allowed.contains(&json!(subnet)) {
        allowed.push(json!(subnet));
        set_network(api, "allow_subnets", &json!(allowed))?;
    }
    Ok(format!(
        "Devices from {subnet} can connect to this server.\n"
    ))
}

fn phone_access(api: &dyn Api, on: bool) -> Result<String, String> {
    set_network(api, "lan_window", &json!(on))?;
    if !on {
        return Ok("Phone access is off.\n".to_owned());
    }
    let until = Instant::now() + LISTEN_WAIT;
    loop {
        let state = state(api)?;
        let lan = &state["lan"];
        if lan["running"] == true {
            return Ok(format!(
                "Phone access is on. Open one of these in a browser on your network:\n{}\
                 Then run: blueteeth-setup sign-in-code\n",
                addresses(lan)
            ));
        }
        if let Some(error) = lan["error"].as_str() {
            return Err(format!("Phone access is on, but isn't working: {error}"));
        }
        if Instant::now() >= until {
            return Err(
                "Phone access is on, but hasn't started yet. Look again with: blueteeth-setup status"
                    .to_owned(),
            );
        }
        std::thread::sleep(LISTEN_POLL);
    }
}

fn play_devices(api: &dyn Api, on: bool) -> Result<String, String> {
    let state = state(api)?;
    if !in_cluster(&state) {
        return Err("This server is on its own, so its devices play here. \
                    Join a cluster first: blueteeth-setup join CODE SERVER"
            .to_owned());
    }
    let id = text(&state["computers"]["this"]["id"]);
    let path = format!("/api/v1/computers/{id}/plays");
    api.ask("POST", &path, Some(&json!({ "on": on })))?;
    Ok(if on {
        "Devices can play on this server.\n".to_owned()
    } else {
        "No devices play on this server. Quick switches skip it.\n".to_owned()
    })
}

fn sign_in_code(api: &dyn Api) -> Result<String, String> {
    if state(api)?["lan"]["running"] != true {
        return Err("Turn phone access on first: blueteeth-setup phone-access on".to_owned());
    }
    let open = api.ask("POST", "/api/v1/lan/code", None)?;
    Ok(format!(
        "Sign-in code, for {} minutes and one browser:\n  {}\n",
        minutes(&open["expires_s"]),
        text(&open["code"])
    ))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Answers with `state`, and keeps what it was asked to change.
    struct Fake {
        state: Value,
        asked: RefCell<Vec<(String, Value)>>,
    }

    impl Fake {
        fn new(state: Value) -> Self {
            Self {
                state,
                asked: RefCell::default(),
            }
        }

        fn asked(&self) -> Vec<(String, Value)> {
            self.asked.borrow().clone()
        }
    }

    impl Api for Fake {
        fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
            if method == "GET" {
                return Ok(self.state.clone());
            }
            let body = body.cloned().unwrap_or(Value::Null);
            self.asked
                .borrow_mut()
                .push((format!("{method} {path}"), body));
            match path {
                "/api/v1/computers" => Ok(json!({"id": "RC00112233445566", "name": "DESK-PC"})),
                "/api/v1/computers/join-code" => Ok(json!({
                    "code": "KQ7M-2XPA-9RTV-HC4D-W8NB",
                    "address": "192.168.1.50",
                    "expires_s": 600
                })),
                "/api/v1/lan/code" => Ok(json!({"code": "123456", "expires_s": 120})),
                _ => Ok(json!({})),
            }
        }
    }

    fn command(line: &str) -> Option<Command> {
        let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        parse(&args)
    }

    fn alone() -> Value {
        json!({
            "service": {"version": "0.5.0", "role": "server"},
            "devices": [],
            "computers": {
                "this": {"name": "SERVER"},
                "cluster": {"in_cluster": false, "members": []},
            },
            "lan": {
                "on": true, "running": true, "error": null, "fingerprint": "AA:BB",
                "urls": ["https://server:47801", "https://192.168.1.20:47801"],
            },
        })
    }

    #[test]
    fn the_command_line_is_read_strictly() {
        assert_eq!(command("status"), Some(Command::Status));
        assert_eq!(command("--help"), Some(Command::Help));
        assert_eq!(
            command("play-devices off"),
            Some(Command::PlayDevices(false))
        );
        assert_eq!(
            command("phone-access off"),
            Some(Command::PhoneAccess(false))
        );
        let join = |replace| {
            Some(Command::Join {
                code: "CODE".into(),
                server: "desk-pc".into(),
                replace,
            })
        };
        assert_eq!(command("join CODE desk-pc"), join(false));
        assert_eq!(command("join CODE desk-pc --replace"), join(true));
        assert_eq!(command("join --replace CODE desk-pc"), join(true));
        for wrong in [
            "",
            "join",
            "join CODE",
            "join CODE desk-pc extra",
            "join CODE --force",
            "phone-access",
            "phone-access maybe",
            "play-devices",
            "status now",
            "leave",
        ] {
            assert_eq!(command(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_full_window_is_only_for_who_can_read_its_token() {
        let window = command("window").unwrap();
        let refused = run(&window, &Fake::new(alone())).unwrap_err();
        assert!(refused.contains("Only for an administrator"), "{refused}");
    }

    #[test]
    fn joining_a_server_with_its_own_devices_asks_first() {
        let join = |replace| Command::Join {
            code: "CODE".into(),
            server: "desk-pc".into(),
            replace,
        };
        let fresh = Fake::new(alone());
        assert!(run(&join(false), &fresh).unwrap().contains("DESK-PC"));
        assert_eq!(
            fresh.asked(),
            [(
                "POST /api/v1/computers".to_owned(),
                json!({"code": "CODE", "address": "desk-pc"})
            )]
        );

        let mut state = alone();
        state["devices"] = json!([{"address": "28:CD:C1:00:00:A1"}]);
        let used = Fake::new(state);
        let refused = run(&join(false), &used).unwrap_err();
        assert!(refused.contains("--replace"), "{refused}");
        assert!(used.asked().is_empty(), "nothing sent");
        run(&join(true), &used).unwrap();
        assert_eq!(used.asked().len(), 1);
    }

    #[test]
    fn phone_access_changes_only_this_server() {
        let fake = Fake::new(alone());
        let said = run(&Command::PhoneAccess(true), &fake).unwrap();
        assert!(said.contains("https://192.168.1.20:47801"), "{said}");
        assert!(said.contains("AA:BB"), "the fingerprint to compare: {said}");
        assert_eq!(
            fake.asked(),
            [(
                "PATCH /api/v1/settings".to_owned(),
                json!({"network": {"lan_window": true}})
            )]
        );

        let mut state = alone();
        state["computers"]["cluster"]["in_cluster"] = json!(true);
        let member = Fake::new(state);
        run(&Command::PhoneAccess(false), &member).unwrap();
        assert_eq!(
            member.asked(),
            [(
                "POST /api/v1/computers/settings".to_owned(),
                json!({"server": "this", "path": "network/lan_window", "value": false})
            )]
        );
    }

    #[test]
    fn a_subnet_is_added_to_those_allowed() {
        let mut settings = alone();
        settings["network"]["allow_subnets"] = json!(["10.0.0.0/8"]);
        let fake = Fake::new(settings);
        let words = ["allow-subnet", "192.168.2.7/24"].map(str::to_owned);
        run(&parse(&words).unwrap(), &fake).unwrap();
        let both = json!(["10.0.0.0/8", "192.168.2.0/24"]);
        assert_eq!(
            fake.asked()[0].1,
            json!({"network": {"allow_subnets": both}})
        );
        assert_eq!(parse(&["allow-subnet", "office"].map(str::to_owned)), None);
    }

    #[test]
    fn a_listener_that_failed_is_an_error() {
        let mut state = alone();
        state["lan"] = json!({"on": true, "running": false, "error": "the port is in use"});
        let fake = Fake::new(state);
        let failed = run(&Command::PhoneAccess(true), &fake).unwrap_err();
        assert!(failed.contains("the port is in use"), "{failed}");
        let no_code = run(&Command::SignInCode, &fake).unwrap_err();
        assert!(no_code.contains("phone-access on"), "{no_code}");
        assert_eq!(fake.asked().len(), 1, "no code opened");
    }

    #[test]
    fn codes_say_how_long_they_last_and_what_to_do() {
        let fake = Fake::new(alone());
        let code = run(&Command::SignInCode, &fake).unwrap();
        assert!(
            code.contains("123456") && code.contains("2 minutes"),
            "{code}"
        );
        let join = run(&Command::AddServer, &fake).unwrap();
        assert!(join.contains("10 minutes"), "{join}");
        assert!(
            join.contains("blueteeth-setup join KQ7M-2XPA-9RTV-HC4D-W8NB 192.168.1.50"),
            "{join}"
        );
    }

    #[test]
    fn status_names_the_cluster_and_phone_access() {
        let said = run(&Command::Status, &Fake::new(alone())).unwrap();
        assert!(
            said.starts_with("SERVER: Blueteeth 0.5.0, server\nCluster: none\n"),
            "{said}"
        );
        let mut state = alone();
        state["computers"]["cluster"] = json!({"in_cluster": true, "members": [
            {"name": "SERVER", "state": "this"},
            {"name": "DESK-PC", "state": "away"},
        ]});
        state["lan"] = json!({"on": false, "running": false, "error": null});
        let said = run(&Command::Status, &Fake::new(state)).unwrap();
        assert!(said.contains("  SERVER: this server\n"), "{said}");
        assert!(said.contains("  DESK-PC: offline\n"), "{said}");
        assert!(said.ends_with("Phone access: off\n"), "{said}");
    }
}
