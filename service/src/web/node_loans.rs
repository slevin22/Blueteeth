//! Borrowing a node from another server of the cluster to update it: when
//! this server has newer firmware than the one the node is connected to
//! (docs/ota.md §10).
//!
//! The node moves the way it goes to a home server (docs/clustering.md
//! "Where a node lives"): its home becomes this server for a while, the other
//! lets it go, it is updated here, and then its home is the lender until it's
//! back there. At the end its home is what the owner had set. The lender needs
//! [`LETS_GO`] or later. Only nodes on Wi-Fi can move.
//!
//! What the home was is in the settings ([`BorrowedNode`]) until then, so a
//! service that stops half way puts it back.

// =============================================================================
// Imports
// =============================================================================

use std::collections::HashMap;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::{json, Value};

use super::model::Link;
use super::pairing::Refused;
use super::settings::BorrowedNode;
use super::{NodeUpdateError, Shared};
use crate::firmware::{self, FirmwareImage};
use crate::ota::OTA_FIRMWARE;

// =============================================================================
// Constants
// =============================================================================

/// How long a node has to come over, and to get back. The server that lets it
/// go keeps it after 30 s without success, and it hears that a little later.
const MOVE_FOR: Duration = Duration::from_secs(60);

/// The first version that lets a node go. Those before took it back each time
/// it called, every 3 s, so it never listened for another server.
const LETS_GO: [u8; 3] = [0, 9, 5];

/// How long its update may take, sending over a poor Wi-Fi link included.
const UPDATE_FOR: Duration = Duration::from_secs(15 * 60);

/// How long the window shows how it ended.
const SHOWN_FOR: Duration = Duration::from_secs(10 * 60);

// =============================================================================
// Types
// =============================================================================

/// The borrowed nodes, by serial.
pub(super) type NodeLoans = HashMap<String, NodeLoan>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Coming,
    Updating,
    Returning,
    Over,
}

/// One borrowed node.
#[derive(Debug, Clone)]
pub(super) struct NodeLoan {
    /// The server it's from: its id and name.
    lender: (String, String),
    version: String,
    step: Step,
    since: Instant,
    error: Option<String>,
    /// It couldn't go back, and is with this server.
    stayed: bool,
}

/// What is known of a borrowed node now.
#[derive(Debug, Clone, Copy)]
struct Facts {
    /// Connected to this server.
    here: bool,
    /// Connected to the lender.
    there: bool,
    /// Its update here, as the state names it.
    update: Option<&'static str>,
    /// How long the step has lasted.
    waited: Duration,
}

/// What to do about it.
#[derive(Debug, PartialEq, Eq)]
enum Do {
    Wait,
    Update,
    /// Send it back; why, if it isn't updated.
    Return(Option<&'static str>),
    /// Put its home back; whether it is still here.
    End {
        stayed: bool,
    },
}

// =============================================================================
// Helpers
// =============================================================================

fn next(step: Step, facts: Facts) -> Do {
    match step {
        Step::Coming if facts.here => Do::Update,
        Step::Coming if facts.waited > MOVE_FOR => Do::Return(Some("It didn't come over")),
        Step::Updating => match facts.update {
            Some("done") => Do::Return(None),
            Some("failed") => Do::Return(Some("The update failed")),
            _ if facts.waited > UPDATE_FOR => Do::Return(Some("The update took too long")),
            _ => Do::Wait,
        },
        Step::Returning if facts.there && !facts.here => Do::End { stayed: false },
        Step::Returning if facts.waited > MOVE_FOR => Do::End { stayed: facts.here },
        Step::Coming | Step::Returning | Step::Over => Do::Wait,
    }
}

fn refused(status: u16, text: impl Into<String>) -> Refused {
    Refused {
        status,
        text: text.into(),
    }
}

/// Whether the server that sent `status` is too old to let a node go.
fn keeps_nodes(status: &Value) -> bool {
    let version = status["version"].as_str().and_then(firmware::parse_version);
    version.is_some_and(|v| v < LETS_GO)
}

/// Whether firmware `version` is newer than what `node` has, and than what
/// the server that holds it would install: that one can update it itself
/// otherwise.
fn is_newer(version: [u8; 3], node: &Value) -> bool {
    let of = |key: &str| node[key].as_str().and_then(firmware::parse_version);
    of("firmware").is_some_and(|f| f >= OTA_FIRMWARE && f < version)
        && of("firmware_available").is_none_or(|theirs| theirs < version)
}

// =============================================================================
// Public API
// =============================================================================

impl Shared {
    /// This server's firmware for `node` (as the state lists it, held by
    /// another server), if it can be sent and is newer than the node's and
    /// that server's.
    fn newer_for(&self, node: &Value) -> Option<Arc<FirmwareImage>> {
        if node["plugged_in"] != true || node["board"]["updates"] == false {
            return None;
        }
        let board = match node["board"]["sdk"].as_str() {
            Some(sdk) => firmware::board(sdk)?,
            None => firmware::default_board(),
        };
        let image = self.firmware_for(board).ok().filter(|_| board.updates)?;
        is_newer(image.version, node).then_some(image)
    }

    /// The nodes this server is borrowing now: the others leave them be.
    pub(super) fn nodes_being_borrowed(&self) -> Vec<String> {
        let loans = self.node_loans();
        let going = loans.iter().filter(|(_, l)| l.step != Step::Over);
        going.map(|(serial, _)| serial.clone()).collect()
    }

    /// Why `node`, held by server `lender`, can't be borrowed.
    fn why_not_borrowed(&self, node: &Value, lender: &str) -> Option<String> {
        let updating = node["update"]["state"].as_str();
        let too_old = || {
            let remote = self.computers().remote_status();
            let id = node["held_by"]["id"].as_str();
            remote.iter().any(|(at, name, status)| {
                id.map_or(name == lender, |id| at == id) && keeps_nodes(status)
            })
        };
        let borrowed = || {
            let remote = self.computers().remote_status();
            remote.iter().any(|(_, _, status)| {
                let all = super::plays::list(&status["borrowing"]);
                all.contains(&node["serial"])
            })
        };
        if node["link"] != "wifi" {
            Some(format!("It's on USB at {lender}, so it can't come over"))
        } else if too_old() {
            Some(format!(
                "Before 0.9.5, {lender} can't let a node go, so it can't come over"
            ))
        } else if updating.is_some_and(|s| ["sending", "verifying", "restarting"].contains(&s)) {
            Some(format!("{lender} is updating it now"))
        } else if borrowed() {
            Some("Another PC is borrowing it now".to_owned())
        } else if !self.config().settings.network.wifi_nodes {
            Some("This PC doesn't take nodes on Wi-Fi (Network page)".to_owned())
        } else if self.computers().paused() {
            Some("This PC is paused".to_owned())
        } else {
            None
        }
    }

    /// Adds to each node another server holds `newer_here` (this server's
    /// firmware for it, if newer, and whether the node can be borrowed for
    /// it), and to each borrowed one `borrow`: how that is going.
    ///
    /// Call it with the settings unlocked.
    pub(super) fn decorate_node_loans(&self, state: &mut Value) {
        let Some(nodes) = state["nodes"].as_array_mut() else {
            return;
        };
        let loans = self.node_loans().clone();
        for node in nodes {
            if let Some(loan) = node["serial"].as_str().and_then(|s| loans.get(s)) {
                node["borrow"] = loan_json(loan);
            }
            let lender = node["held_by"]["name"].as_str().map(str::to_owned);
            if let Some((lender, image)) = lender.zip(self.newer_for(node)) {
                node["newer_here"] = json!({
                    "version": image.version_text(),
                    "why_not": self.why_not_borrowed(node, &lender),
                });
            }
        }
    }

    /// Borrows node `serial` from the server that holds it, to update it
    /// here and give it back.
    ///
    /// # Errors
    /// [`Refused`]: 404 if no other server holds it, 409 if it can't be
    /// borrowed or there's nothing newer here.
    pub fn borrow_node(&self, serial: &str) -> Result<Value, Refused> {
        let (id, name, node) = self
            .computers()
            .remote_status()
            .into_iter()
            .find_map(|(id, name, status)| {
                let nodes = super::plays::list(&status["nodes"]);
                let node = nodes
                    .iter()
                    .find(|n| n["serial"] == serial && n["plugged_in"] == true)?;
                Some((id, name, node.clone()))
            })
            .ok_or_else(|| refused(404, "No other server has that node connected"))?;
        let image = self
            .newer_for(&node)
            .ok_or_else(|| refused(409, "This PC has no newer firmware for that node"))?;
        if let Some(why) = self.why_not_borrowed(&node, &name) {
            return Err(refused(409, why));
        }
        // Locked through the settings change: the tick sees both or neither.
        let mut loans = self.node_loans();
        if loans.get(serial).is_some_and(|l| l.step != Step::Over) {
            return Err(refused(409, "That node is being borrowed already"));
        }
        let version = image.version_text();
        let loan = NodeLoan {
            lender: (id.clone(), name.clone()),
            version: version.clone(),
            step: Step::Coming,
            since: Instant::now(),
            error: None,
            stayed: false,
        };
        loans.insert(serial.to_owned(), loan);
        let own = self.computers().own_id();
        let lent = self.edit_settings(|c| {
            let before = c.nodes.get(serial).and_then(|n| n.home.clone());
            let borrowed = BorrowedNode {
                before,
                now: own.clone(),
                lender: Some((id.clone(), name.clone())),
            };
            c.borrowed_nodes.insert(serial.to_owned(), borrowed);
            c.set_node_home(serial, Some(&own));
            Ok(())
        });
        if let Err(e) = lent {
            loans.remove(serial);
            return Err(e.into());
        }
        drop(loans);
        info!("node {serial}: borrowed from {name} to update it to {version}");
        self.state_changed();
        Ok(json!({ "borrowing": true, "version": version, "from": name }))
    }

    /// Moves every loan on; called once a second. Loans left by a service
    /// that stopped half way end here too.
    pub fn node_loans_tick(&self, now: Instant) {
        let loans: Vec<(String, NodeLoan)> = {
            let mut loans = self.node_loans();
            loans.retain(|_, l| l.step != Step::Over || now.duration_since(l.since) < SHOWN_FOR);
            loans.iter().map(|(s, l)| (s.clone(), l.clone())).collect()
        };
        let going = |serial: &str| {
            loans
                .iter()
                .any(|(s, l)| s == serial && l.step != Step::Over)
        };
        let left: Vec<String> = {
            let config = self.config();
            let all = config.borrowed_nodes.keys();
            all.filter(|s| !going(s)).cloned().collect()
        };
        for serial in left {
            // Unless it was borrowed since the look above.
            let live = self
                .node_loans()
                .get(&serial)
                .is_some_and(|l| l.step != Step::Over);
            if !live {
                self.resume_return(&serial, now);
            }
        }
        for (serial, loan) in loans.iter().filter(|(_, l)| l.step != Step::Over) {
            self.move_loan_on(serial, loan, now);
        }
    }

    /// The service stops: every borrowed node's home is as it was.
    pub fn end_node_loans(&self) {
        let all: Vec<String> = self.config().borrowed_nodes.keys().cloned().collect();
        for serial in all {
            self.put_home_back(&serial);
        }
    }

    /// A node borrowed before the service was killed: it goes back to the
    /// server it's from, then its home is as it was.
    fn resume_return(&self, serial: &str, now: Instant) {
        let borrowed = self.config().borrowed_nodes.get(serial).cloned();
        let Some(lender) = borrowed.and_then(|b| b.lender) else {
            self.put_home_back(serial);
            return;
        };
        let loan = NodeLoan {
            lender,
            version: String::new(),
            step: Step::Returning,
            since: now,
            error: None,
            stayed: false,
        };
        self.node_loans().insert(serial.to_owned(), loan.clone());
        let why = "Blueteeth restarted while it was here".to_owned();
        self.send_back(serial, &loan, Some(why), now);
    }

    fn move_loan_on(&self, serial: &str, loan: &NodeLoan, now: Instant) {
        // The owner chose another home meanwhile: that counts.
        let ours = {
            let config = self.config();
            let home = config.nodes.get(serial).and_then(|n| n.home.as_ref());
            let lent = config.borrowed_nodes.get(serial);
            lent.is_some_and(|b| home == Some(&b.now))
        };
        let facts = {
            let model = self.model();
            let link = model.node_link(serial).map(|(link, _)| link);
            Facts {
                here: link.is_some_and(|l| l != Link::Computer),
                there: false,
                update: model.update_state(serial, now),
                waited: now.saturating_duration_since(loan.since),
            }
        };
        let holder = self.computers().holder_of_node(serial);
        let facts = Facts {
            there: holder.as_ref() == Some(&loan.lender.0),
            ..facts
        };
        if !ours {
            if loan.step != Step::Returning {
                let why = "Its home server was changed meanwhile".to_owned();
                self.set_step(serial, loan.step, Some(why), now);
            }
            self.end_loan(serial, facts.here, now);
            return;
        }
        match next(loan.step, facts) {
            Do::Wait => {}
            Do::Update => match self.start_update(serial, false) {
                Ok(_) => self.set_step(serial, Step::Updating, None, now),
                // It has only just come: it says its version in a moment.
                Err(NodeUpdateError::FirmwareUnknown | NodeUpdateError::NotConnected)
                    if facts.waited <= MOVE_FOR => {}
                Err(e) => self.send_back(serial, loan, Some(e.to_string()), now),
            },
            Do::Return(why) => {
                let why = why.map(|why| {
                    let said = (loan.step == Step::Updating)
                        .then(|| self.model().update_error(serial))
                        .flatten();
                    said.unwrap_or_else(|| why.to_owned())
                });
                self.send_back(serial, loan, why, now);
            }
            Do::End { stayed } => self.end_loan(serial, stayed, now),
        }
    }

    fn send_back(&self, serial: &str, loan: &NodeLoan, error: Option<String>, now: Instant) {
        let (id, name) = &loan.lender;
        match &error {
            None => info!("node {serial}: updated; it goes back to {name}"),
            Some(why) => warn!("node {serial}: borrowed, but not updated: {why}"),
        }
        self.edit_settings_anyway(|c| {
            if let Some(borrowed) = c.borrowed_nodes.get_mut(serial) {
                borrowed.now.clone_from(id);
                c.set_node_home(serial, Some(id));
            }
        });
        self.set_step(serial, Step::Returning, error, now);
    }

    fn end_loan(&self, serial: &str, stayed: bool, now: Instant) {
        self.put_home_back(serial);
        if let Some(loan) = self.node_loans().get_mut(serial) {
            loan.step = Step::Over;
            loan.since = now;
            loan.stayed = stayed;
        }
        self.state_changed();
    }

    fn set_step(&self, serial: &str, step: Step, error: Option<String>, now: Instant) {
        if let Some(loan) = self.node_loans().get_mut(serial) {
            loan.step = step;
            loan.since = now;
            loan.error = error;
        }
        self.state_changed();
    }

    /// The home the owner had set, unless it was set to another since.
    fn put_home_back(&self, serial: &str) {
        self.edit_settings_anyway(|c| {
            let Some(borrowed) = c.borrowed_nodes.remove(serial) else {
                return;
            };
            let home = c.nodes.get(serial).and_then(|n| n.home.as_ref());
            if home == Some(&borrowed.now) {
                c.set_node_home(serial, borrowed.before.as_deref());
            }
        });
    }

    fn node_loans(&self) -> MutexGuard<'_, NodeLoans> {
        self.node_loans
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// A node's `borrow` in the state: `state` is `coming`, `updating`,
/// `returning`, `done` or `failed`.
fn loan_json(loan: &NodeLoan) -> Value {
    json!({
        "state": match loan.step {
            Step::Coming => "coming",
            Step::Updating => "updating",
            Step::Returning => "returning",
            Step::Over if loan.error.is_some() => "failed",
            Step::Over => "done",
        },
        "server": loan.lender.1,
        "version": loan.version,
        "error": loan.error,
        "stayed": loan.stayed,
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use crate::web::settings::Config;

    const NODE: &str = "N1";
    const HERE: &str = "RC0000000000000A";
    const DESK: &str = "RC0000000000000B";
    const HOME: &str = "RC0000000000000C";

    fn facts(here: bool, there: bool, update: Option<&'static str>, seconds: u64) -> Facts {
        Facts {
            here,
            there,
            update,
            waited: Duration::from_secs(seconds),
        }
    }

    #[test]
    fn a_borrowed_node_comes_is_updated_and_goes_back() {
        assert_eq!(next(Step::Coming, facts(false, true, None, 5)), Do::Wait);
        assert_eq!(next(Step::Coming, facts(true, true, None, 5)), Do::Update);
        // Restarting into it, it's nowhere.
        let gone = facts(false, false, Some("restarting"), 90);
        assert_eq!(next(Step::Updating, gone), Do::Wait);
        let done = facts(true, false, Some("done"), 200);
        assert_eq!(next(Step::Updating, done), Do::Return(None));
        assert_eq!(next(Step::Returning, facts(true, false, None, 5)), Do::Wait);
        let back = next(Step::Returning, facts(false, true, None, 20));
        assert_eq!(back, Do::End { stayed: false });
    }

    #[test]
    fn a_lender_from_before_0_9_5_keeps_its_nodes() {
        for (version, keeps) in [("0.9.4", true), ("0.9.5", false), ("0.10.0", false)] {
            assert_eq!(
                keeps_nodes(&json!({"version": version})),
                keeps,
                "{version}"
            );
        }
        assert!(!keeps_nodes(&json!({})), "not known yet");
    }

    #[test]
    fn only_firmware_the_lender_doesnt_have_is_newer_here() {
        let node =
            |has: &str, theirs: Value| json!({"firmware": has, "firmware_available": theirs});
        let newer = |node: Value| is_newer([0, 25, 0], &node);
        assert!(newer(node("0.24.0", json!("0.24.0"))));
        assert!(newer(node("0.24.0", Value::Null)), "it has none");
        assert!(newer(json!({"firmware": "0.24.0"})), "it doesn't say");
        // It was updated too: it updates the node itself.
        assert!(!newer(node("0.24.0", json!("0.25.0"))));
        assert!(!newer(node("0.24.0", json!("0.26.0"))));
        assert!(!newer(node("0.25.0", json!("0.24.0"))), "nothing to do");
        assert!(!newer(node("0.8.0", Value::Null)), "it can't update itself");
    }

    #[test]
    fn one_that_gets_stuck_is_given_up() {
        for (step, stuck) in [
            (Step::Coming, facts(false, true, None, 61)),
            (Step::Updating, facts(true, false, Some("failed"), 9)),
            (Step::Updating, facts(true, false, Some("sending"), 901)),
        ] {
            assert!(matches!(next(step, stuck), Do::Return(Some(_))), "{step:?}");
        }
        let here = next(Step::Returning, facts(true, false, None, 61));
        assert_eq!(here, Do::End { stayed: true });
    }

    #[test]
    fn the_home_is_put_back_after_a_stop_unless_it_was_changed() {
        let logs = Arc::new(crate::web::logs::LogRing::default());
        let shared = Shared::new(Config::default(), None, logs);
        let home = || shared.config().nodes.get(NODE).and_then(|n| n.home.clone());
        let lend = |before: Option<&str>| {
            let mut c = shared.config();
            c.set_node_home(NODE, Some(HERE));
            let borrowed = BorrowedNode {
                before: before.map(str::to_owned),
                now: HERE.into(),
                lender: None,
            };
            c.borrowed_nodes.insert(NODE.into(), borrowed);
        };
        lend(Some(HOME));
        shared.end_node_loans();
        assert_eq!(home().as_deref(), Some(HOME));
        // The service was killed: the next one's first look does it.
        lend(None);
        shared.node_loans_tick(Instant::now());
        assert_eq!(home(), None);
        assert!(shared.config().borrowed_nodes.is_empty());
        // Known where it's from: there first, for as long as that may take.
        lend(Some(HOME));
        let from = Some((DESK.to_owned(), "Desk".to_owned()));
        shared.config().borrowed_nodes.get_mut(NODE).unwrap().lender = from;
        let start = Instant::now();
        shared.node_loans_tick(start);
        assert_eq!(home().as_deref(), Some(DESK));
        assert_eq!(shared.nodes_being_borrowed(), [NODE]);
        shared.node_loans_tick(start + MOVE_FOR + Duration::from_secs(1));
        assert_eq!(home().as_deref(), Some(HOME));
        assert!(shared.nodes_being_borrowed().is_empty());
        lend(Some(HOME));
        shared.config().set_node_home(NODE, Some(DESK));
        shared.end_node_loans();
        assert_eq!(home().as_deref(), Some(DESK), "the owner chose it since");
    }
}
