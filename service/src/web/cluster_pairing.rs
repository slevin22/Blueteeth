//! Asking the cluster's other servers (docs/clustering.md): which one holds a
//! node or device, passing a request on to it, and looking for devices and
//! pairing them over the whole cluster. The window and MQTT ask here; each
//! server's own nodes are asked through [`super::pairing`].

// =============================================================================
// Imports
// =============================================================================

use std::collections::BTreeMap;
use std::time::Instant;

use serde_json::{json, Value};

use super::computers::merge_pairing;
use super::model::address_text;
use super::pairing::{waits_for_a_yes, Refused};
use super::Shared;
use crate::tunnel::bonds::Address;

// =============================================================================
// Helpers
// =============================================================================

/// The nodes to look on, split between this server and the others.
#[derive(Debug, PartialEq, Eq)]
struct Split {
    /// This server's (`None`: all of them).
    here: Option<Vec<String>>,
    /// The other servers', by server.
    there: BTreeMap<String, Vec<String>>,
}

/// Splits `nodes` (`None`: every node) by who holds them, given the nodes
/// each other server has (`remote`).
fn split(nodes: Option<Vec<String>>, remote: BTreeMap<String, Vec<String>>) -> Split {
    let Some(nodes) = nodes else {
        return Split {
            here: None,
            there: remote,
        };
    };
    let elsewhere = |serial: &String| remote.values().any(|theirs| theirs.contains(serial));
    let here = nodes.iter().filter(|n| !elsewhere(n)).cloned().collect();
    let there = remote
        .iter()
        .map(|(id, theirs)| {
            let picked: Vec<String> = theirs
                .iter()
                .filter(|n| nodes.contains(n))
                .cloned()
                .collect();
            (id.clone(), picked)
        })
        .filter(|(_, picked)| !picked.is_empty())
        .collect();
    Split {
        here: Some(here),
        there,
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// Passes a request on to server `id`, as its window takes it: its answer.
    ///
    /// # Errors
    /// Its refusal, or 502 if it couldn't be asked.
    pub(crate) fn ask_server(
        &self,
        id: &str,
        method: &str,
        path: &str,
        body: &Value,
    ) -> Result<Value, Refused> {
        let body = if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        let (status, answer) = self
            .computers()
            .forward_request(id, method, path, &body)
            .map_err(|text| Refused { status: 502, text })?;
        let answer: Value = serde_json::from_slice(&answer).unwrap_or_default();
        if status < 300 {
            return Ok(answer);
        }
        Err(Refused {
            status,
            text: answer["error"].as_str().map_or_else(
                || format!("the other server answered {status}"),
                str::to_owned,
            ),
        })
    }

    /// The other server holding node `serial`, when this one doesn't.
    #[must_use]
    pub fn node_elsewhere(&self, serial: &str) -> Option<String> {
        let here = {
            let model = self.model();
            model
                .nodes
                .iter()
                .any(|n| n.serial == serial && n.plugged_in)
        };
        if here {
            None
        } else {
            self.computers().holder_of_node(serial)
        }
    }

    /// The other server whose node holds the device at `address`, when it
    /// isn't connected through one of this computer's own nodes. A link from
    /// another computer isn't one: the device plays here, but its node is the
    /// other's.
    #[must_use]
    pub fn device_elsewhere(&self, address: &str) -> Option<String> {
        let here = {
            let model = self.model();
            model.devices.iter().any(|d| {
                d.address == address
                    && d.connected
                    && !d
                        .node
                        .as_deref()
                        .is_some_and(crate::computers::is_computer_id)
            })
        };
        if here {
            None
        } else {
            self.computers().holder_of_device(address)
        }
    }

    /// The other servers' own pairing parts: id, name and `pairing`.
    pub(super) fn remote_pairing(&self) -> Vec<(String, String, Value)> {
        self.computers()
            .remote_status()
            .into_iter()
            .map(|(id, name, status)| (id, name, status["pairing"].clone()))
            .collect()
    }

    /// The other server whose pairing this window shows, as [`merge_pairing`]
    /// picks it: a running one before a finished one, this server's first.
    pub(super) fn pairing_elsewhere(&self) -> Option<String> {
        let (running, any) = {
            let radio = self.radio();
            (radio.pairing(Instant::now()), radio.has_pair_job())
        };
        if running {
            return None;
        }
        let mut theirs = self.remote_pairing();
        theirs.retain(|(_, _, p)| p["pair"].is_object());
        let at = theirs
            .iter()
            .position(|(_, _, p)| p["pair"]["result"].is_null())
            .or((!any && !theirs.is_empty()).then_some(0))?;
        Some(theirs.swap_remove(at).0)
    }

    /// Drops the finished pairings the other servers still show, but
    /// `except`'s: one left behind would show up in place of the one just
    /// cleared.
    fn clear_remote_pairs(&self, except: Option<&str>) {
        for (id, _, pairing) in self.remote_pairing() {
            if pairing["pair"]["result"].is_string() && Some(id.as_str()) != except {
                let _ = self.ask_server(&id, "DELETE", "/api/v1/pair", &Value::Null);
            }
        }
    }

    /// Clears a finished pairing on every server, or cancels the one this
    /// window shows running.
    ///
    /// # Errors
    /// [`Refused`] for one that can't be stopped now.
    pub fn dismiss_pair_everywhere(&self) -> Result<Value, Refused> {
        let shown = self.pairing_elsewhere();
        let answer = match &shown {
            Some(id) => self.ask_server(id, "DELETE", "/api/v1/pair", &Value::Null),
            None => self.dismiss_pair(),
        };
        self.radio().clear_finished_pair();
        self.clear_remote_pairs(shown.as_deref());
        answer
    }

    /// The other servers' nodes that can pair, by server.
    fn remote_pairing_nodes(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (id, _, status) in self.computers().remote_status() {
            for node in status["nodes"].as_array().into_iter().flatten() {
                if node["plugged_in"] == true && node["pairing"] == true {
                    if let Some(serial) = node["serial"].as_str() {
                        out.entry(id.clone()).or_default().push(serial.to_owned());
                    }
                }
            }
        }
        out
    }

    /// Stops the other servers' searches but `except`'s.
    fn stop_remote_scans(&self, except: Option<&str>) {
        for (id, _, pairing) in self.remote_pairing() {
            if pairing["scan"]["running"] == true && Some(id.as_str()) != except {
                let _ = self.ask_server(&id, "DELETE", "/api/v1/scan", &Value::Null);
            }
        }
    }

    /// Stops looking, on every server.
    pub fn stop_scan_everywhere(&self) -> Value {
        let here = self.stop_scan();
        self.stop_remote_scans(None);
        here
    }

    /// Stops looking and drops what was found, on every server. One too old
    /// to know this keeps its list until its next search.
    pub fn clear_scan_everywhere(&self) -> Value {
        let here = self.clear_scan();
        for (id, _, pairing) in self.remote_pairing() {
            if pairing["scan"].is_object() {
                let _ = self.ask_server(&id, "DELETE", "/api/v1/scan/results", &Value::Null);
            }
        }
        here
    }

    /// Looks for devices on every node of the cluster, or on `nodes`,
    /// whichever server holds them: each server starts its own.
    ///
    /// # Errors
    /// [`Refused`] if no node could start.
    pub fn scan_everywhere(
        &self,
        nodes: Option<Vec<String>>,
        seconds: Option<u8>,
    ) -> Result<Value, Refused> {
        let Split { here, there } = split(nodes, self.remote_pairing_nodes());
        let mut answers = Vec::new();
        if here.as_ref().is_none_or(|h| !h.is_empty()) {
            answers.push(self.start_scan(here, seconds));
        }
        for (id, nodes) in &there {
            let body = json!({ "nodes": nodes, "seconds": seconds });
            answers.push(self.ask_server(id, "POST", "/api/v1/scan", &body));
        }
        let (started, refused): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
        let started: Vec<Value> = started.into_iter().flatten().collect();
        if started.is_empty() {
            // Another server's answer, which comes last, says more than this
            // one's "no node" when the nodes are there.
            let why = refused.into_iter().filter_map(Result::err).next_back();
            return Err(why.unwrap_or_else(|| Refused {
                status: 409,
                text: "No node is connected".into(),
            }));
        }
        let list = |key: &str| -> Vec<Value> {
            started
                .iter()
                .flat_map(|s| s[key].as_array().cloned().unwrap_or_default())
                .collect()
        };
        let mut nodes = list("nodes");
        nodes.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        Ok(json!({
            "scanning": true,
            "seconds": started[0]["seconds"],
            "nodes": nodes,
            "skipped": list("skipped"),
        }))
    }

    /// Pairs a device a search found, or an unknown one asked about, through
    /// `node`, or the node of the cluster that hears it best.
    ///
    /// # Errors
    /// [`Refused`] with the window's words.
    pub fn pair_everywhere(&self, address: Address, node: Option<&str>) -> Result<Value, Refused> {
        self.pair_over_cluster(address, node, false)
    }

    /// [`Self::pair_everywhere`] for MQTT
    /// ([`start_pair_controller`](Shared::start_pair_controller)).
    ///
    /// # Errors
    /// [`Refused`] with the window's words.
    pub fn pair_controller_everywhere(
        &self,
        address: Address,
        node: Option<&str>,
    ) -> Result<Value, Refused> {
        self.pair_over_cluster(address, node, true)
    }

    fn pair_over_cluster(
        &self,
        address: Address,
        node: Option<&str>,
        controller: bool,
    ) -> Result<Value, Refused> {
        // Where it pairs: the server asking about it (an unknown device),
        // else the one holding the node asked for, else the one holding the
        // node that hears it best over the whole cluster.
        let wanted = address_text(&address);
        let remote = self.remote_pairing();
        let asked_elsewhere = || {
            remote.iter().find_map(|(id, _, p)| {
                p["asks"]
                    .as_array()?
                    .iter()
                    .any(|a| a["address"] == wanted.as_str())
                    .then(|| id.clone())
            })
        };
        let mut node = node.map(str::to_owned);
        let asked_here = self.radio().has_ask(None, Some(&address));
        let asked_there = asked_elsewhere();
        if controller && (asked_here || asked_there.is_some()) {
            return Err(waits_for_a_yes());
        }
        let target = if asked_here {
            None
        } else if let Some(id) = asked_there {
            Some(id)
        } else {
            if node.is_none() {
                let mut merged = self.pairing_json();
                merge_pairing(&mut merged, &remote, &self.signal_offsets());
                node = merged["scan"]["results"]
                    .as_array()
                    .and_then(|r| r.iter().find(|r| r["address"] == wanted.as_str()))
                    .and_then(|r| r["best"].as_str())
                    .map(str::to_owned);
            }
            let theirs = self.remote_pairing_nodes();
            node.as_ref().and_then(|n| {
                theirs
                    .iter()
                    .find(|(_, nodes)| nodes.contains(n))
                    .map(|(id, _)| id.clone())
            })
        };
        let answer = match &target {
            Some(id) => {
                let mut body = json!({ "address": wanted, "node": node });
                let plain = body.clone();
                if controller {
                    body["controller"] = json!(true);
                }
                match self.ask_server(id, "POST", "/api/v1/pair", &body) {
                    // 0.9.4 or older doesn't know the word, and approves
                    // nothing itself: what is approved below counts.
                    Err(e) if controller && e.status == 400 => {
                        self.ask_server(id, "POST", "/api/v1/pair", &plain)
                    }
                    answer => answer,
                }
            }
            None if controller => self.start_pair_controller(address, node.as_deref()),
            None => self.start_pair(address, node.as_deref()),
        }?;
        // The radio quiet and the list still: every other search stops.
        if target.is_some() {
            // That one may be a client, or too old to say so itself.
            self.approve(address, controller.then_some(0));
            self.stop_scan();
            self.radio().clear_finished_pair();
        }
        self.stop_remote_scans(target.as_deref());
        self.clear_remote_pairs(target.as_deref());
        Ok(answer)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_are_split_by_the_server_that_holds_them() {
        let list =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };
        let remote = BTreeMap::from([
            ("DESK".to_owned(), list(&["D1", "D2"])),
            ("DEN".to_owned(), list(&["E1"])),
        ]);
        let all = split(None, remote.clone());
        assert_eq!((all.here, all.there), (None, remote.clone()));
        let some = split(Some(list(&["A1", "D2"])), remote.clone());
        assert_eq!(some.here, Some(list(&["A1"])));
        assert_eq!(
            some.there,
            BTreeMap::from([("DESK".to_owned(), list(&["D2"]))])
        );
        let theirs = split(Some(list(&["E1"])), remote);
        assert_eq!(theirs.here, Some(Vec::new()), "none here");
    }
}
