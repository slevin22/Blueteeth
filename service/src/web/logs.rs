//! The Log page's lines: a logger that writes as `env_logger` does and also
//! keeps the service's info, warning and error lines in a ring, where the
//! window reads them and live event streams wait for new ones.

// =============================================================================
// Imports
// =============================================================================

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use log::{Level, LevelFilter, Log, Metadata, Record, SetLoggerError};
use serde_json::{json, Value};

use super::settings::Config;
use super::time::rfc3339;

// =============================================================================
// Constants
// =============================================================================

/// Lines kept.
pub const CAPACITY: usize = 500;

/// Lines from targets starting with this are kept (the library `roamba`
/// and the binary `roamba_service`).
const TARGET_PREFIX: &str = "roamba";

// =============================================================================
// Types
// =============================================================================

/// One kept line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Its number, from 1, rising.
    pub seq: u64,
    /// When, RFC 3339 UTC.
    pub time: String,
    /// `error`, `warn` or `info`.
    pub level: &'static str,
    /// The node it's about (serial), when the text starts `node <serial>`.
    pub node: Option<String>,
    /// The text.
    pub text: String,
}

#[derive(Default)]
struct Ring {
    lines: VecDeque<LogLine>,
    last_seq: u64,
}

/// The kept lines, shared by the logger and the window.
#[derive(Default)]
pub struct LogRing {
    ring: Mutex<Ring>,
    changed: Condvar,
}

/// The logger: `env_logger` plus the ring.
pub struct Capture {
    inner: env_logger::Logger,
    ring: Arc<LogRing>,
}

// =============================================================================
// Public API
// =============================================================================

impl LogRing {
    fn lock(&self) -> MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a line and wakes the streams waiting for one.
    pub fn push(&self, level: &'static str, text: String) {
        let node = node_serial(&text).map(str::to_owned);
        let mut ring = self.lock();
        ring.last_seq += 1;
        let line = LogLine {
            seq: ring.last_seq,
            time: rfc3339(SystemTime::now()),
            level,
            node,
            text,
        };
        ring.lines.push_back(line);
        while ring.lines.len() > CAPACITY {
            ring.lines.pop_front();
        }
        drop(ring);
        self.changed.notify_all();
    }

    /// The number of the newest line (0 before any).
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        self.lock().last_seq
    }

    /// The kept lines numbered after `seq`.
    #[must_use]
    pub fn after(&self, seq: u64) -> Vec<LogLine> {
        lines_after(&self.lock(), seq)
    }

    /// Like [`after`](Self::after), but waits up to `timeout` for a line
    /// when there is none yet.
    #[must_use]
    pub fn wait_after(&self, seq: u64, timeout: Duration) -> Vec<LogLine> {
        let ring = self.lock();
        let (ring, _) = self
            .changed
            .wait_timeout_while(ring, timeout, |ring| ring.last_seq <= seq)
            .unwrap_or_else(PoisonError::into_inner);
        lines_after(&ring, seq)
    }
}

impl Capture {
    /// Installs the logger for the process: `RUST_LOG` chooses what is
    /// written (default `info`), and the ring gets `roamba` info and above.
    ///
    /// # Errors
    /// If a logger is already installed.
    pub fn install(ring: Arc<LogRing>) -> Result<(), SetLoggerError> {
        let inner =
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
                .build();
        let max = inner.filter().max(LevelFilter::Info);
        log::set_boxed_logger(Box::new(Self { inner, ring }))?;
        log::set_max_level(max);
        Ok(())
    }
}

impl Log for Capture {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.inner.enabled(metadata) || kept(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        if self.inner.matches(record) {
            self.inner.log(record);
        }
        if kept(record.metadata()) {
            self.ring
                .push(level_name(record.level()), record.args().to_string());
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// The node serial a line is about: `node 2307AB: ...` gives `2307AB`.
#[must_use]
pub fn node_serial(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("node ")?;
    let end = rest.find([' ', ':']).unwrap_or(rest.len());
    let serial = &rest[..end];
    (!serial.is_empty() && serial.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(serial)
}

/// A line as the API gives it; `source` is the node's name, or `Service`.
#[must_use]
pub fn line_json(line: &LogLine, config: &Config) -> Value {
    let source = line.node.as_deref().map_or_else(
        || "Service".to_owned(),
        |serial| super::node_name(config, serial),
    );
    json!({
        "seq": line.seq,
        "time": line.time,
        "level": line.level,
        "source": source,
        "text": line.text,
    })
}

// =============================================================================
// Helpers
// =============================================================================

fn kept(metadata: &Metadata<'_>) -> bool {
    metadata.level() <= Level::Info && metadata.target().starts_with(TARGET_PREFIX)
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Error => "error",
        Level::Warn => "warn",
        _ => "info",
    }
}

fn lines_after(ring: &Ring, seq: u64) -> Vec<LogLine> {
    ring.lines.iter().filter(|l| l.seq > seq).cloned().collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_lines_name_their_node() {
        assert_eq!(node_serial("node 2307AB: tunnel open"), Some("2307AB"));
        assert_eq!(node_serial("node 2307AB dev 1: gone"), Some("2307AB"));
        assert_eq!(node_serial("node 2307AB"), Some("2307AB"));
        assert_eq!(node_serial("nodes are scanned"), None);
        assert_eq!(node_serial("node : odd"), None);
        assert_eq!(node_serial("Roamba service running"), None);
    }

    #[test]
    fn the_ring_keeps_the_newest_lines() {
        let ring = LogRing::default();
        for i in 0..(CAPACITY + 10) {
            ring.push("info", format!("line {i}"));
        }
        let lines = ring.after(0);
        assert_eq!(lines.len(), CAPACITY);
        assert_eq!(lines[0].seq, 11);
        assert_eq!(ring.last_seq(), (CAPACITY + 10) as u64);
        assert_eq!(ring.after(ring.last_seq() - 2).len(), 2);
    }

    #[test]
    fn sources_use_node_names() {
        let ring = LogRing::default();
        ring.push("warn", "node 2307AB71: refused".into());
        ring.push("info", "service up".into());
        let mut config = Config::default();
        config.nodes.insert(
            "2307AB71".into(),
            super::super::settings::NodeSettings {
                name: Some("Den".into()),
                ..Default::default()
            },
        );
        let lines = ring.after(0);
        assert_eq!(line_json(&lines[0], &config)["source"], "Den");
        assert_eq!(
            line_json(&lines[0], &Config::default())["source"],
            "Node AB71"
        );
        assert_eq!(line_json(&lines[1], &config)["source"], "Service");
        assert_eq!(line_json(&lines[1], &config)["level"], "info");
    }

    #[test]
    fn waiting_returns_at_once_when_lines_exist() {
        let ring = LogRing::default();
        ring.push("info", "a".into());
        assert_eq!(ring.wait_after(0, Duration::from_secs(5)).len(), 1);
        assert!(ring.wait_after(1, Duration::from_millis(10)).is_empty());
    }
}
