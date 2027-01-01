//! Requests about devices: pairing them, their settings, and how they do.

use std::time::{Instant, SystemTime};

use serde_json::{json, Value};

use super::answers::{error, ok, optional_body, parse_body, refusable};
use super::routes::valid_serial;
use super::{Answer, Asker, Window};
use crate::web::lan;
use crate::web::pairing::Refused;
use crate::web::{testing, Shared};

impl Window {
    pub(super) fn quick_edit(
        &self,
        body: &[u8],
        edit: impl FnOnce(&Shared, &Value) -> Result<Value, Refused>,
    ) -> Answer {
        match parse_body(body) {
            Ok(body) => refusable(edit(&self.shared, &body), 200),
            Err(answer) => answer,
        }
    }

    /// The programs with a window on the PC `id`, from its own service.
    pub(super) fn list_programs(&self, id: &str, passed_on: bool) -> Answer {
        if passed_on || id == self.shared.computers().own_id() {
            return ok(&self.shared.list_programs());
        }
        let path = format!("/api/v1/programs/{id}");
        refusable(self.shared.ask_server(id, "POST", &path, &json!({})), 200)
    }

    /// Listens to a device on the computer it plays on ([`crate::web::quick`]).
    pub(super) fn device_buttons(&self, address: &str, body: &[u8], passed_on: bool) -> Answer {
        let request = match parse_body(body) {
            Ok(request) => request,
            Err(answer) => return answer,
        };
        // Asked five times a second while somebody listens: not built anew.
        let Some(at) = self.shared.device_read_lately_at(address) else {
            return error(404, "That device isn't connected now. Wake it first.");
        };
        if at == self.shared.computers().own_id() {
            return ok(&self.shared.quick_listen(address, request["start"] == true));
        }
        if passed_on {
            return error(409, "That device has just moved. Try again.");
        }
        let path = format!("/api/v1/devices/{address}/buttons");
        refusable(self.shared.ask_server(&at, "POST", &path, &request), 200)
    }

    /// A device's live facts: how it's connected from the server holding its
    /// node, and its controls from the computer it plays on, as only that one
    /// reads them. `controls_error` says why it couldn't be asked.
    pub(super) fn diagnose_device(&self, address: &str, asker: &Asker) -> Answer {
        // What is typed on a keyboard is for an admin.
        let may_see = self.role(asker) == lan::Role::Admin;
        let own = self.shared.diagnose(address);
        // Read many times a second: the state others keep fresh will do.
        let own_id = self.shared.computers().own_id();
        let plays_at = self.shared.device_read_lately_at(address);
        let plays_at = plays_at.unwrap_or_else(|| own_id.clone());
        let holder = self.shared.device_elsewhere(address);
        let ask = |server: &str| self.ask_diagnose(server, address, may_see);
        let base = match &holder {
            Some(holder) => ask(holder).or_else(|why| own.clone().map_err(|_| why)),
            None => own.clone(),
        };
        let answer = if holder.as_ref().unwrap_or(&own_id) == &plays_at {
            base
        } else {
            let controls = if plays_at == own_id {
                own
            } else {
                ask(&plays_at)
            };
            match (base, controls) {
                (Ok(facts), Ok(controls)) => Ok(testing::with_controls(facts, &controls)),
                (Err(_), controls) => controls,
                (Ok(mut facts), Err(refused)) => {
                    facts["controls_error"] = json!(refused.text);
                    Ok(facts)
                }
            }
        };
        refusable(answer.map(|f| testing::shown(f, may_see)), 200)
    }

    /// How often each device had input that plays on the computer `pc`, or on
    /// this one.
    pub(super) fn inputs(&self, pc: Option<&str>) -> Answer {
        let own_id = self.shared.computers().own_id();
        match pc.filter(|id| *id != own_id) {
            Some(pc) => refusable(
                self.shared
                    .ask_server(pc, "GET", "/api/v1/inputs", &Value::Null),
                200,
            ),
            None => ok(&json!({ "inputs": self.shared.model().inputs() })),
        }
    }

    /// A device's signal over the last ten minutes. The server holding its
    /// node hears it, so that one's readings are added to this one's.
    pub(super) fn signal(&self, address: &str, passed_on: bool) -> Answer {
        let own = || {
            let model = self.shared.model();
            model
                .signal
                .json(address, Instant::now(), SystemTime::now())
        };
        let holder = if passed_on {
            None
        } else {
            self.shared.device_elsewhere(address)
        };
        let Some(holder) = holder else {
            return ok(&own());
        };
        let path = format!("/api/v1/signal?device={address}");
        let theirs = self.shared.ask_server(&holder, "GET", &path, &Value::Null);
        // Read after the wait, so both clocks are of the same moment.
        let mut all = own();
        // What came here with a device played over that server is the same
        // readings, under the server's id instead of the node's.
        if let Some(nodes) = all["nodes"].as_array_mut() {
            nodes.retain(|n| {
                !n["node"]
                    .as_str()
                    .is_some_and(crate::computers::is_computer_id)
            });
        }
        // One before 0.9.1 refuses: the window keeps what it sees live.
        if let Ok(theirs) = theirs {
            crate::web::signal::add_others(&mut all, &theirs);
        }
        ok(&all)
    }

    /// The facts another server has of a device; with the keys held if the
    /// asker may see them and that server reads them (since 0.9.0).
    fn ask_diagnose(&self, server: &str, address: &str, keys: bool) -> Result<Value, Refused> {
        let keys = keys && !crate::role::is_client() && self.shared.knows_wishes(server);
        let path = format!(
            "/api/v1/devices/{address}/diagnose{}",
            if keys { "/keys" } else { "" }
        );
        self.shared.ask_server(server, "GET", &path, &Value::Null)
    }

    pub(super) fn patch_device(&self, address: &str, body: &[u8]) -> Answer {
        let patch = match parse_body(body) {
            Ok(patch) => patch,
            Err(answer) => return answer,
        };

        refusable(self.shared.patch_device(address, &patch, "window"), 200)
    }

    /// `POST /api/v1/scan`: on every node of the cluster, or the ones asked
    /// for ([`Shared::scan_everywhere`]).
    pub(super) fn start_scan(&self, body: &[u8], passed_on: bool) -> Answer {
        #[derive(serde::Deserialize, Default)]
        #[serde(deny_unknown_fields)]
        struct Scan {
            nodes: Option<Vec<String>>,
            seconds: Option<u8>,
        }
        let Ok(scan) = optional_body::<Scan>(body) else {
            return error(
                400,
                "send {\"nodes\": [serials] or null, \"seconds\": 1 to 60}",
            );
        };
        if let Some(nodes) = &scan.nodes {
            if nodes.is_empty() || nodes.len() > 16 || !nodes.iter().all(|n| valid_serial(n)) {
                return error(400, "nodes: 1 to 16 node serials, or null for all");
            }
        }
        refusable(
            if passed_on {
                self.shared.start_scan(scan.nodes, scan.seconds)
            } else {
                self.shared.scan_everywhere(scan.nodes, scan.seconds)
            },
            202,
        )
    }

    pub(super) fn stop_scan(&self, passed_on: bool) -> Answer {
        ok(&if passed_on {
            self.shared.stop_scan()
        } else {
            self.shared.stop_scan_everywhere()
        })
    }

    pub(super) fn clear_scan(&self, passed_on: bool) -> Answer {
        ok(&if passed_on {
            self.shared.clear_scan()
        } else {
            self.shared.clear_scan_everywhere()
        })
    }

    pub(super) fn pair(&self, body: &[u8], passed_on: bool) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Pair {
            address: String,
            node: Option<String>,
            /// From MQTT on another server: as a controller only.
            #[serde(default)]
            controller: bool,
        }
        let Ok(pair) = serde_json::from_slice::<Pair>(body) else {
            return error(
                400,
                "send {\"address\": \"AA:BB:CC:DD:EE:FF\", \"node\": serial or null}",
            );
        };
        let Some(address) = crate::hex::address(&pair.address) else {
            return error(400, "address: AA:BB:CC:DD:EE:FF");
        };
        let node = pair.node.as_deref();
        if node.is_some_and(|n| !valid_serial(n)) {
            return error(
                400,
                "node: a node serial, or null for the one that hears it best",
            );
        }
        refusable(
            if pair.controller {
                self.shared.start_pair_controller(address, node)
            } else if passed_on {
                self.shared.start_pair(address, node)
            } else {
                self.shared.pair_everywhere(address, node)
            },
            202,
        )
    }

    /// `DELETE /api/v1/pair`: on every server, unless another passed it on.
    pub(super) fn dismiss_pair(&self, passed_on: bool) -> Answer {
        let answer = if passed_on {
            self.shared.dismiss_pair()
        } else {
            self.shared.dismiss_pair_everywhere()
        };
        refusable(answer, 200)
    }

    pub(super) fn pair_input(&self, body: &[u8], passed_on: bool) -> Answer {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            answer: String,
            passkey: Option<u32>,
        }
        let Ok(input) = serde_json::from_slice::<Input>(body) else {
            return error(
                400,
                "send {\"answer\": \"accept\" | \"reject\" | \"passkey\", \"passkey\": 123456}",
            );
        };
        if !passed_on {
            let elsewhere = if input.answer == "refuse" {
                let here = self.shared.radio().has_ask(input.passkey, None);
                (!here)
                    .then(|| {
                        self.shared
                            .remote_pairing()
                            .into_iter()
                            .find_map(|(id, _, p)| {
                                p["asks"]
                                    .as_array()?
                                    .iter()
                                    .any(|a| a["id"].as_u64() == input.passkey.map(u64::from))
                                    .then_some(id)
                            })
                    })
                    .flatten()
            } else {
                self.shared.pairing_elsewhere()
            };
            if let Some(id) = elsewhere {
                let body = json!({ "answer": input.answer, "passkey": input.passkey });
                let answer = self
                    .shared
                    .ask_server(&id, "POST", "/api/v1/pair/input", &body);
                return refusable(answer, 202);
            }
        }
        refusable(self.shared.pair_input(&input.answer, input.passkey), 202)
    }
}
