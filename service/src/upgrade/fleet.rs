//! Upgrading every server and client of the cluster, one after the other,
//! from one server's window (docs/clustering.md, "Upgrading every server").
//!
//! Each is only told to go, and does the rest itself ([`super`]). The next
//! one is asked once the one before is back on the new version, so the nodes
//! and controllers of one PC at a time are without it. First the other
//! servers, then the clients (owner, 2026-12-24), which go on being managed
//! meanwhile, and last the server whose window it is: its own restart ends
//! the round here, and the end is said after it is back ([`Fleet::settle`]).
//!
//! The round stops at the first that fails. Those that can't take part
//! (offline, or on a version from before this) are skipped and named.

// =============================================================================
// Imports
// =============================================================================

use std::sync::Arc;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::{Deserialize, Serialize};

use super::{now, Found, Progress, State, Upgrades, SHOWN_FOR};

// =============================================================================
// Constants
// =============================================================================

/// How long a server may be out of reach before the round gives up on it.
const AWAY: Duration = Duration::from_secs(10 * 60);
/// How long one server may take in all.
const EACH: Duration = Duration::from_secs(60 * 60);
/// How often a server is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(1);

// =============================================================================
// Types
// =============================================================================

/// Where a server is in the round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Turn {
    /// Its turn hasn't come (or never came, once the round has stopped).
    Waiting,
    /// As [`State::Checking`].
    Checking,
    /// As [`State::Downloading`].
    Downloading,
    /// As [`State::Installing`].
    Installing,
    /// Out of reach since it began installing.
    Restarting,
    /// As [`State::UpToDate`].
    UpToDate,
    /// As [`State::Done`].
    Done,
    /// As [`State::Failed`].
    Failed,
    /// Left out; why is in [`Server::why`].
    Skipped,
}

/// One server in the round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Whether it is the server whose round this is.
    pub this: bool,
    /// Whether it is a client.
    #[serde(default)]
    pub client: bool,
    /// Where it is.
    pub state: Turn,
    /// The version it found or has now.
    pub version: Option<String>,
    /// How much it has downloaded, while it does.
    pub percent: Option<u8>,
    /// Why it was skipped or failed, a sentence.
    pub why: Option<String>,
}

/// A round of every server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fleet {
    /// Whether it is under way.
    pub running: bool,
    /// The servers, in the order of their turns.
    pub servers: Vec<Server>,
    /// When it started or ended, seconds since 1970.
    pub at: u64,
}

/// A server that may take part, before the round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Whether it is a client.
    pub client: bool,
    /// Why it can't take part, if it can't.
    pub obstacle: Option<String>,
}

/// The cluster's other servers.
pub trait Others: Send + Sync {
    /// Tells server `id` to upgrade itself. Answers its upgrade's id.
    ///
    /// # Errors
    /// Why it wasn't asked, or won't.
    fn ask(&self, id: &str) -> Result<String, String>;

    /// The upgrade server `id` says it has now; `None` while it can't be
    /// reached.
    fn look(&self, id: &str) -> Option<Progress>;
}

/// How long the round waits for what.
#[derive(Clone, Copy)]
struct Patience {
    away: Duration,
    each: Duration,
    look_every: Duration,
}

// =============================================================================
// Helpers
// =============================================================================

impl From<State> for Turn {
    fn from(state: State) -> Self {
        match state {
            State::Checking => Self::Checking,
            State::UpToDate => Self::UpToDate,
            State::Downloading => Self::Downloading,
            State::Installing => Self::Installing,
            State::Done => Self::Done,
            State::Failed => Self::Failed,
        }
    }
}

impl Turn {
    /// Whether the server is at it now.
    fn active(self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading | Self::Installing | Self::Restarting
        )
    }
}

impl Server {
    fn new(of: Candidate, this: bool) -> Self {
        Self {
            id: of.id,
            name: of.name,
            this,
            client: of.client,
            state: if of.obstacle.is_some() {
                Turn::Skipped
            } else {
                Turn::Waiting
            },
            version: None,
            percent: None,
            why: of.obstacle,
        }
    }

    fn follow(&mut self, progress: &Progress) {
        self.state = progress.state.into();
        self.version.clone_from(&progress.version);
        self.percent = progress.percent;
        self.why.clone_from(&progress.error);
    }

    fn fail(&mut self, why: String) {
        self.state = Turn::Failed;
        self.percent = None;
        self.why = Some(why);
    }
}

impl Fleet {
    fn new(others: Vec<Candidate>, this: Candidate) -> Self {
        let mut others = others;
        others.sort_by_key(|o| (o.client, o.name.to_lowercase(), o.id.clone()));
        let mut servers: Vec<Server> = others.into_iter().map(|o| Server::new(o, false)).collect();
        servers.push(Server::new(this, true));
        Self {
            running: true,
            servers,
            at: now(),
        }
    }

    fn end(&mut self) {
        self.running = false;
        self.at = now();
    }

    /// Whether it is still worth showing at `now`.
    pub(super) fn current(&self, now: u64) -> bool {
        self.running || now.saturating_sub(self.at) < SHOWN_FOR.as_secs()
    }

    /// Shows this server's own upgrade while it is this server's turn.
    pub(super) fn mirror(&mut self, one: &Progress) {
        if !self.running {
            return;
        }
        let own = self.servers.iter_mut().find(|s| s.this);
        if let Some(own) = own.filter(|own| own.state.active()) {
            own.follow(one);
        }
    }

    /// How a round under way when the service stopped went: this server's own
    /// turn is as its upgrade `one` says; anything earlier was cut off.
    pub(super) fn settle(&mut self, one: Option<&Progress>) {
        if !self.running {
            return;
        }
        for server in self.servers.iter_mut().filter(|s| s.state.active()) {
            match one.filter(|_| server.this) {
                Some(one) => server.follow(one),
                None => server.fail(
                    "Blueteeth restarted on the server that upgrades them all, so how this one went isn't known"
                        .to_owned(),
                ),
            }
        }
        self.end();
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Upgrades {
    /// Starts upgrading `others` and then `this` server from the manifest at
    /// `url`, on a thread of its own. The others are told to go through
    /// `cluster`, and look at their own update address.
    ///
    /// # Errors
    /// Why not: an upgrade is under way, or no server can take part.
    pub fn start_all(
        self: &Arc<Self>,
        others: Vec<Candidate>,
        mut this: Candidate,
        cluster: Arc<dyn Others>,
        url: String,
        found: Found,
    ) -> Result<(), String> {
        this.obstacle = self.obstacle();
        let fleet = Fleet::new(others, this);
        if fleet.servers.iter().all(|s| s.state == Turn::Skipped) {
            return Err("None of the servers can be upgraded from here now".into());
        }
        {
            let mut inner = self.inner();
            if let Some(why) = inner.under_way() {
                return Err(why.to_owned());
            }
            inner.kept.all = Some(fleet);
            Self::save(&inner);
        }
        let me = Arc::clone(self);
        let patience = Patience {
            away: AWAY,
            each: EACH,
            look_every: LOOK_EVERY,
        };
        self.on_a_thread(move || me.run_all(cluster.as_ref(), &url, &found, patience))
            .inspect_err(|_| self.change_all(Fleet::end))
    }

    fn change_all(&self, change: impl FnOnce(&mut Fleet)) {
        let mut inner = self.inner();
        if let Some(all) = &mut inner.kept.all {
            change(all);
        }
        Self::save(&inner);
    }

    /// Changes the server with `id` in the round.
    fn change(&self, id: &str, change: impl FnOnce(&mut Server)) {
        let mut inner = self.inner();
        let all = inner.kept.all.as_mut();
        let Some(server) = all.and_then(|all| all.servers.iter_mut().find(|s| s.id == id)) else {
            return;
        };
        let before = server.state;
        change(server);
        // Percents aren't worth a write.
        if server.state != before {
            Self::save(&inner);
        }
    }

    fn run_all(&self, cluster: &dyn Others, url: &str, found: &Found, patience: Patience) {
        let turns: Vec<Server> = {
            let inner = self.inner();
            let all = inner.kept.all.as_ref();
            all.map(|all| all.servers.clone()).unwrap_or_default()
        };
        for server in turns.iter().filter(|s| s.state == Turn::Waiting) {
            info!("upgrade: {}'s turn", server.name);
            self.change(&server.id, |s| s.state = Turn::Checking);
            if server.this {
                self.inner().begin();
                self.run(url, found);
            } else if let Err(why) = self.see_through(cluster, &server.id, patience) {
                warn!("upgrade: {}: {why}; the round stops", server.name);
                self.change(&server.id, |s| s.fail(why));
                break;
            }
        }
        self.change_all(Fleet::end);
    }

    /// Has server `id` upgrade itself, and waits until it has.
    fn see_through(
        &self,
        cluster: &dyn Others,
        id: &str,
        patience: Patience,
    ) -> Result<(), String> {
        let asked = cluster.ask(id)?;
        let start = Instant::now();
        let mut heard = start;
        while start.elapsed() < patience.each {
            std::thread::sleep(patience.look_every);
            // Only this upgrade: its status may be from just before.
            match cluster.look(id).filter(|p| p.id == asked) {
                Some(progress) => {
                    heard = Instant::now();
                    if progress.state == State::Failed {
                        return Err(progress.error.unwrap_or_else(|| "It failed".into()));
                    }
                    self.change(id, |s| s.follow(&progress));
                    if progress.state.finished() {
                        return Ok(());
                    }
                }
                None if heard.elapsed() >= patience.away => {
                    return Err(format!(
                        "It hasn't been back for {} minutes",
                        patience.away.as_secs() / 60
                    ));
                }
                None => self.change(id, |s| {
                    if s.state == Turn::Installing {
                        s.state = Turn::Restarting;
                    }
                }),
            }
        }
        Err("It took too long".into())
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::super::tests::{nothing, releasing, Bench, URL};
    use super::*;
    use std::collections::{HashMap, VecDeque};
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;

    /// Servers that go through a script of looks once asked.
    #[derive(Default)]
    struct Script {
        looks: Mutex<HashMap<String, VecDeque<Option<State>>>>,
        asked: Mutex<Vec<String>>,
        refuses: Option<&'static str>,
    }

    impl Script {
        fn with(mut self, id: &str, looks: &[Option<State>]) -> Self {
            let looks = looks.iter().copied().collect();
            self.looks.get_mut().unwrap().insert(id.into(), looks);
            self
        }
    }

    impl Others for Script {
        fn ask(&self, id: &str) -> Result<String, String> {
            self.asked.lock().unwrap().push(id.into());
            match self.refuses {
                Some(why) => Err(why.into()),
                None => Ok(format!("run-{id}")),
            }
        }

        fn look(&self, id: &str) -> Option<Progress> {
            let mut looks = self.looks.lock().unwrap();
            let all = looks.get_mut(id)?;
            // The last one stays.
            let state = if all.len() > 1 {
                all.pop_front()?
            } else {
                *all.front()?
            }?;
            Some(Progress {
                id: format!("run-{id}"),
                state,
                from: "0.0.1".into(),
                version: Some("99.0.0".into()),
                percent: None,
                error: (state == State::Failed).then(|| "no room on the disk".into()),
                at: 0,
            })
        }
    }

    fn candidate(id: &str, obstacle: Option<&str>) -> Candidate {
        Candidate {
            id: id.into(),
            name: id.to_uppercase(),
            client: false,
            obstacle: obstacle.map(str::to_owned),
        }
    }

    fn client(id: &str, obstacle: Option<&str>) -> Candidate {
        Candidate {
            client: true,
            ..candidate(id, obstacle)
        }
    }

    const PATIENCE: Patience = Patience {
        away: Duration::from_millis(40),
        each: Duration::from_secs(20),
        look_every: Duration::from_millis(1),
    };

    /// The round with `others`, this server last, on this thread.
    fn round(b: &Bench, others: Vec<Candidate>, script: &Script) -> Fleet {
        b.upgrades.inner().kept.all = Some(Fleet::new(others, candidate("me", None)));
        let found = nothing();
        b.upgrades.run_all(script, URL, &found, PATIENCE);
        b.upgrades.inner().kept.all.clone().unwrap()
    }

    fn states(fleet: &Fleet) -> Vec<(&str, Turn)> {
        fleet
            .servers
            .iter()
            .map(|s| (s.id.as_str(), s.state))
            .collect()
    }

    #[test]
    fn each_waits_for_the_one_before_and_this_one_is_last() {
        use State::{Checking, Done, Downloading, Installing, UpToDate};
        let b = releasing("0.0.1");
        let script = Script::default()
            .with(
                "den",
                &[
                    None,
                    Some(Checking),
                    Some(Downloading),
                    Some(Installing),
                    None,
                    None,
                    Some(Done),
                ],
            )
            .with("desk", &[Some(UpToDate)]);
        let others = vec![
            candidate("desk", None),
            candidate("attic", Some("It is offline")),
            candidate("den", None),
        ];
        let end = round(&b, others, &script);
        assert_eq!(
            states(&end),
            [
                ("attic", Turn::Skipped),
                ("den", Turn::Done),
                ("desk", Turn::UpToDate),
                ("me", Turn::UpToDate),
            ]
        );
        assert_eq!(end.servers[0].why.as_deref(), Some("It is offline"));
        assert_eq!(*script.asked.lock().unwrap(), ["den", "desk"]);
        assert!(!end.running);
    }

    #[test]
    fn clients_come_after_the_servers_and_before_this_one() {
        let b = releasing("0.0.1");
        let script = Script::default()
            .with(
                "a-couch",
                &[Some(State::Installing), None, Some(State::Done)],
            )
            .with("desk", &[Some(State::Done)]);
        let others = vec![
            client("a-couch", None),
            client("b-laptop", Some("It is offline")),
            candidate("desk", None),
        ];
        let end = round(&b, others, &script);
        assert_eq!(
            states(&end),
            [
                ("desk", Turn::Done),
                ("a-couch", Turn::Done),
                ("b-laptop", Turn::Skipped),
                ("me", Turn::UpToDate),
            ]
        );
        assert_eq!(*script.asked.lock().unwrap(), ["desk", "a-couch"]);
        assert!(end.servers[1].client && !end.servers[0].client);
    }

    #[test]
    fn the_first_that_fails_stops_the_round() {
        let b = releasing("99.0.0");
        let script = Script::default()
            .with("a", &[Some(State::Downloading), Some(State::Failed)])
            .with("b", &[Some(State::Done)]);
        let others = vec![candidate("a", None), candidate("b", None)];
        let end = round(&b, others, &script);
        assert_eq!(
            states(&end),
            [
                ("a", Turn::Failed),
                ("b", Turn::Waiting),
                ("me", Turn::Waiting)
            ]
        );
        assert_eq!(end.servers[0].why.as_deref(), Some("no room on the disk"));
        assert_eq!(*script.asked.lock().unwrap(), ["a"]);
        assert_eq!(b.installs.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_server_that_refuses_or_never_comes_back_stops_it_too() {
        let b = releasing("99.0.0");
        let script = Script {
            refuses: Some("busy"),
            ..Script::default()
        };
        let end = round(&b, vec![candidate("a", None)], &script);
        assert_eq!(end.servers[0].why.as_deref(), Some("busy"));

        let gone = Script::default().with("a", &[Some(State::Installing), None]);
        let end = round(&b, vec![candidate("a", None)], &gone);
        assert_eq!(end.servers[0].state, Turn::Failed);
        assert!(end.servers[0].why.as_ref().unwrap().contains("been back"));
        assert_eq!(end.servers[1].state, Turn::Waiting);
    }

    #[test]
    fn the_end_is_known_after_this_servers_own_restart() {
        let b = releasing("99.0.0");
        let mut fleet = Fleet::new(vec![candidate("a", None)], candidate("me", None));
        fleet.servers[0].state = Turn::Done;
        fleet.servers[1].state = Turn::Installing;
        let mut one = Progress::begin();
        one.state = State::Installing;
        one.version = Some(crate::updates::VERSION.into());
        {
            let mut inner = b.upgrades.inner();
            inner.file = Some(b.file());
            inner.kept.one = Some(one);
            inner.kept.all = Some(fleet.clone());
            Upgrades::save(&inner);
        }
        b.upgrades.load(b.file());
        let end = b.upgrades.inner().kept.all.clone().unwrap();
        assert_eq!(states(&end), [("a", Turn::Done), ("me", Turn::Done)]);
        assert!(!end.running);

        // Cut off while another server was at it.
        fleet.servers[0].state = Turn::Downloading;
        fleet.servers[1].state = Turn::Waiting;
        fleet.settle(None);
        assert_eq!(states(&fleet), [("a", Turn::Failed), ("me", Turn::Waiting)]);
    }

    #[test]
    fn a_round_and_an_upgrade_exclude_each_other() {
        let b = releasing("99.0.0");
        b.upgrades.inner().kept.all = Some(Fleet::new(Vec::new(), candidate("me", None)));
        let one = b.upgrades.start(URL.into(), nothing());
        assert!(one.unwrap_err().contains("All servers"));
        let all = b.upgrades.start_all(
            Vec::new(),
            candidate("me", None),
            Arc::new(Script::default()),
            URL.into(),
            nothing(),
        );
        assert!(all.is_err());
    }
}
