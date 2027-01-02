//! The Log page's lines: a logger that writes as `env_logger` does and also
//! keeps the service's info, warning and error lines in a ring, where the
//! window reads them and live event streams wait for new ones.
//!
//! The settings' `advanced.log_detail` adds the service's debug lines
//! (`detailed`) at once, and `advanced.keep_logs_days` writes every kept
//! line to a daily file, `blueteeth-YYYY-MM-DD.log` (UTC dates) under
//! `%ProgramData%\Blueteeth\logs\`, deleting files older than that many days
//! (0: no files). Nothing the service logs at any level carries keys,
//! passwords or the window token: their types print without them.
//!
//! Control characters in a line (from a device's name, say) are written as
//! escapes (`\n`, `\u{85}`), on the console, in the ring and in the files,
//! so text from outside can't forge a line of its own.

// =============================================================================
// Imports
// =============================================================================

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record, SetLoggerError};
use serde_json::{json, Value};

use super::settings::Config;
use super::time::{civil_from_days, rfc3339};

// =============================================================================
// Constants
// =============================================================================

/// Lines kept.
pub const CAPACITY: usize = 500;

/// Lines from targets starting with this are kept (the library `blueteeth`
/// and the binary `blueteeth_service`).
const TARGET_PREFIX: &str = "blueteeth";

/// The most of a daily file one answer has: passed on between servers, it
/// stays well under the largest message they take (1 MiB), escapes and all.
pub const DAY_PART: u64 = 256 * 1024;

/// The daily files' names start with one of these: `blueteeth-`, or `roamba-`
/// from before the rename to Blueteeth (docs/rename.md), still pruned.
const FILE_PREFIXES: [&str; 3] = ["blueteeth-", "roambt-", "roamba-"];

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

/// Where daily log files go and how long they're kept.
#[derive(Default)]
struct Files {
    /// The folder, or `None` for no files.
    dir: Option<PathBuf>,
    /// Days to keep (0: no files).
    keep_days: u16,
    /// Today's file, open, and its day (days since 1970, UTC).
    open: Option<(i64, File)>,
}

/// The kept lines, shared by the logger and the window.
#[derive(Default)]
pub struct LogRing {
    ring: Mutex<Ring>,
    changed: Condvar,
    /// Debug lines are kept too (`advanced.log_detail = "detailed"`).
    detailed: AtomicBool,
    files: Mutex<Files>,
}

/// The most `RUST_LOG` asks for, once the logger is installed.
static ENV_MAX: OnceLock<LevelFilter> = OnceLock::new();

/// Part of a log file another program is writing.
#[derive(Debug, PartialEq, Eq)]
pub struct FilePart {
    /// Whole lines, at most [`DAY_PART`] bytes of them.
    pub text: String,
    /// The byte after them: where the next part starts, now or once there is more.
    pub end: u64,
    /// Whether there is more already.
    pub more: bool,
    /// The file's size. Below the byte asked for: the file was started afresh.
    pub size: u64,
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
        let text = match escape_controls(&text) {
            Cow::Borrowed(_) => text,
            Cow::Owned(escaped) => escaped,
        };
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

    /// Follows the settings: `detailed` keeps debug lines too (and raises
    /// the process's log level at once); `keep_days` of daily files in
    /// `dir` (0 or no folder: none). Old files are deleted when either
    /// changes and at each new day.
    pub fn configure(&self, detailed: bool, keep_days: u16, dir: Option<PathBuf>) {
        self.detailed.store(detailed, Ordering::Relaxed);
        if let Some(env) = ENV_MAX.get() {
            let wanted = if detailed {
                LevelFilter::Debug
            } else {
                LevelFilter::Info
            };
            log::set_max_level((*env).max(wanted));
        }
        let mut files = self.files();
        let dir = dir.filter(|_| keep_days > 0);
        if files.dir == dir && files.keep_days == keep_days {
            return; // any settings change comes here: the folder isn't read
        }
        files.open = None;
        files.dir = dir;
        files.keep_days = keep_days;
        if let Some(dir) = files.dir.clone() {
            prune(&dir, today(), keep_days);
        }
    }

    /// Whether debug lines are kept.
    #[must_use]
    pub fn detailed(&self) -> bool {
        self.detailed.load(Ordering::Relaxed)
    }

    /// The daily files there are: each one's date (`YYYY-MM-DD`, UTC) and
    /// size in bytes, oldest first.
    #[must_use]
    pub fn days(&self) -> Vec<(String, u64)> {
        let Some(dir) = self.files().dir.clone() else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut days: Vec<(String, u64)> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let date = name.strip_prefix(FILE_PREFIXES[0])?.strip_suffix(".log")?;
                // Asked of the file: a folder's listing may be behind.
                let size = fs::metadata(entry.path()).ok()?.len();
                valid_date(date).then(|| (date.to_owned(), size))
            })
            .collect();
        days.sort();
        days
    }

    /// Up to [`DAY_PART`] of the daily file of `date` from byte `from`, in
    /// whole lines, and where the next part starts (`None`: that was all).
    /// `None` if there is no such file.
    #[must_use]
    pub fn day_part(&self, date: &str, from: u64) -> Option<(String, Option<u64>)> {
        if !valid_date(date) {
            return None; // never a path of the asker's making
        }
        let dir = self.files().dir.clone()?;
        let path = dir.join(format!("{}{date}.log", FILE_PREFIXES[0]));
        if crate::private_files::is_untrusted(&path) {
            return None;
        }
        let (mut bytes, full) = read_part(&path, from)?;
        if full {
            whole_lines(&mut bytes);
        }
        let next = full.then(|| from + bytes.len() as u64);
        Some((String::from_utf8_lossy(&bytes).into_owned(), next))
    }

    fn files(&self) -> MutexGuard<'_, Files> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Appends a line to today's file, if files are kept. A file that
    /// can't be written is skipped quietly (logging about it would loop).
    pub fn write_file(&self, level: &str, text: &str) {
        let now = SystemTime::now();
        self.write_file_at(level, text, now);
    }

    fn write_file_at(&self, level: &str, text: &str, now: SystemTime) {
        let mut files = self.files();
        let Some(dir) = files.dir.clone() else {
            return;
        };
        let day = day_of(now);
        if files.open.as_ref().is_none_or(|(open, _)| *open != day) {
            files.open = None;
            prune(&dir, day, files.keep_days);
            if crate::private_files::create_dir(&dir).is_err() {
                return;
            }
            match open_log(&dir.join(file_name(day))) {
                Ok(file) => files.open = Some((day, file)),
                Err(_) => return,
            }
        }
        if let Some((_, file)) = &mut files.open {
            let text = escape_controls(text);
            let _ = writeln!(file, "{} {:5} {text}", rfc3339(now), level.to_uppercase());
        }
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

/// The part of the file at `path` from byte `from`. A line still being
/// written is left for the next part. `None` if it can't be read.
#[must_use]
pub fn file_part(path: &Path, from: u64) -> Option<FilePart> {
    if crate::private_files::is_untrusted(path) {
        return None;
    }
    let size = fs::metadata(path).ok()?.len();
    let (mut bytes, full) = read_part(path, from)?;
    if !whole_lines(&mut bytes) && !full {
        bytes.clear();
    }
    Some(FilePart {
        end: from + bytes.len() as u64,
        text: String::from_utf8_lossy(&bytes).into_owned(),
        more: full,
        size,
    })
}

/// Up to [`DAY_PART`] bytes of a file from byte `from`, and whether it's that many.
fn read_part(path: &Path, from: u64) -> Option<(Vec<u8>, bool)> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.take(DAY_PART).read_to_end(&mut bytes).ok()?;
    let full = bytes.len() as u64 == DAY_PART;
    Some((bytes, full))
}

/// Cuts `bytes` after its last line end; false if it has none.
fn whole_lines(bytes: &mut Vec<u8>) -> bool {
    let end = bytes.iter().rposition(|b| *b == b'\n');
    if let Some(end) = end {
        bytes.truncate(end + 1);
    }
    end.is_some()
}

impl Capture {
    /// Installs the logger for the process: `RUST_LOG` chooses what is
    /// written (default `info`), and the ring gets `blueteeth` info and above.
    ///
    /// # Errors
    /// If a logger is already installed.
    pub fn install(ring: Arc<LogRing>) -> Result<(), SetLoggerError> {
        let inner =
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
                .build();
        let env = inner.filter();
        let detailed = ring.detailed();
        log::set_boxed_logger(Box::new(Self { inner, ring }))?;
        let _ = ENV_MAX.set(env);
        let wanted = if detailed {
            LevelFilter::Debug
        } else {
            LevelFilter::Info
        };
        log::set_max_level(env.max(wanted));
        Ok(())
    }
}

impl Log for Capture {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.inner.enabled(metadata) || kept(metadata, self.ring.detailed())
    }

    fn log(&self, record: &Record<'_>) {
        let printed = self.inner.matches(record);
        let kept = kept(record.metadata(), self.ring.detailed());
        if !printed && !kept {
            return;
        }
        let text = record.args().to_string();
        let text = match escape_controls(&text) {
            Cow::Borrowed(_) => text,
            Cow::Owned(escaped) => escaped,
        };
        if printed {
            self.inner.log(
                &Record::builder()
                    .args(format_args!("{text}"))
                    .metadata(record.metadata().clone())
                    .module_path(record.module_path())
                    .file(record.file())
                    .line(record.line())
                    .build(),
            );
        }
        if kept {
            let level = level_name(record.level());
            if !printed {
                // A debug line `RUST_LOG` doesn't print: on the console too.
                eprintln!(
                    "[{} DEBUG {}] {text}",
                    rfc3339(SystemTime::now()),
                    record.target()
                );
            }
            self.ring.write_file(level, &text);
            self.ring.push(level, text);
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

/// `text` with control characters written as escapes: `\n`, `\r`, `\t`,
/// and `\u{..}` for the other C0 and C1 controls, DEL, and the Unicode line
/// and paragraph separators. Unchanged (borrowed) if there are none.
#[must_use]
pub fn escape_controls(text: &str) -> Cow<'_, str> {
    let forging = |c: char| c.is_control() || c == '\u{2028}' || c == '\u{2029}';
    if !text.contains(forging) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if forging(c) => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

// =============================================================================
// Helpers
// =============================================================================

/// Opens a daily file to add to (owner-only on Unix); never one the
/// start-up check found owned by another user.
fn open_log(path: &Path) -> std::io::Result<File> {
    if crate::private_files::is_untrusted(path) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn kept(metadata: &Metadata<'_>, detailed: bool) -> bool {
    let most = if detailed { Level::Debug } else { Level::Info };
    metadata.level() <= most && metadata.target().starts_with(TARGET_PREFIX)
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Error => "error",
        Level::Warn => "warn",
        Level::Info => "info",
        _ => "debug",
    }
}

/// Days since 1970-01-01, UTC.
fn day_of(time: SystemTime) -> i64 {
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    i64::try_from(secs / 86_400).unwrap_or(0)
}

fn today() -> i64 {
    day_of(SystemTime::now())
}

/// The daily file's name: `blueteeth-2026-12-16.log`.
fn file_name(day: i64) -> String {
    let (year, month, date) = civil_from_days(day);
    format!("blueteeth-{year:04}-{month:02}-{date:02}.log")
}

/// Whether `date` is written as a daily file's is: `2026-12-16`.
#[must_use]
pub fn valid_date(date: &str) -> bool {
    date.len() == 10
        && date.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 4 | 7) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// Deletes daily files in `dir` older than `keep_days` days before `day`
/// (today and the days before it, `keep_days` in all, stay). Only files
/// named as [`file_name`] makes them are touched.
fn prune(dir: &Path, day: i64, keep_days: u16) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    // The `YYYY-MM-DD` of a daily file, whichever name it has.
    let date = |name: &str| {
        let rest = FILE_PREFIXES.iter().find_map(|p| name.strip_prefix(p))?;
        let date = rest.strip_suffix(".log")?;
        let digits = |b: u8| b.is_ascii_digit() || b == b'-';
        (date.len() == 10 && date.bytes().all(digits)).then(|| date.to_owned())
    };
    let Some(oldest_kept) = date(&file_name(day - i64::from(keep_days.max(1)) + 1)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // ISO dates sort as text.
        if date(&name).is_some_and(|d| d < oldest_kept) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn lines_after(ring: &Ring, seq: u64) -> Vec<LogLine> {
    ring.lines.iter().filter(|l| l.seq > seq).cloned().collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn old_files_go_when_the_folder_or_the_days_change_and_at_a_new_day() {
        let dir = std::env::temp_dir().join(format!("blueteeth-prune-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("blueteeth-2020-01-01.log");
        let ring = LogRing::default();
        let there_after = |keep_days: u16| {
            fs::write(&old, b"").unwrap();
            ring.configure(false, keep_days, Some(dir.clone()));
            old.exists()
        };
        assert!(!there_after(7), "first set");
        assert!(there_after(7), "the same: the folder isn't looked at");
        assert!(!there_after(5), "other days");
        fs::write(&old, b"").unwrap();
        ring.write_file("info", "the day's first line");
        assert!(!old.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn node_lines_name_their_node() {
        assert_eq!(node_serial("node 2307AB: tunnel open"), Some("2307AB"));
        assert_eq!(node_serial("node 2307AB dev 1: gone"), Some("2307AB"));
        assert_eq!(node_serial("node 2307AB"), Some("2307AB"));
        assert_eq!(node_serial("nodes are scanned"), None);
        assert_eq!(node_serial("node : odd"), None);
        assert_eq!(node_serial("Blueteeth service running"), None);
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
    fn daily_files_are_written_and_old_ones_deleted() {
        let dir = std::env::temp_dir().join(format!("blueteeth-logs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(file_name(20_438), "blueteeth-2025-12-16.log");
        let day = today();
        for d in day - 9..day {
            fs::write(dir.join(file_name(d)), "old\n").unwrap();
        }
        fs::write(dir.join("notes.txt"), "mine").unwrap();
        // Files from before the rename are pruned by the same rule.
        let old_name = |d: i64| file_name(d).replacen("blueteeth-", "roamba-", 1);
        fs::write(dir.join(old_name(day - 9)), "old\n").unwrap();
        let newer_name = file_name(day - 8).replacen("blueteeth-", "roambt-", 1);
        fs::write(dir.join(newer_name), "old\n").unwrap();
        fs::write(dir.join(old_name(day - 1)), "old\n").unwrap();
        let ring = LogRing::default();
        // Configuring prunes at once.
        ring.configure(false, 7, Some(dir.clone()));
        let mut names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut expected: Vec<String> = (day - 6..day).map(file_name).collect();
        expected.push("notes.txt".into());
        expected.push(old_name(day - 1));
        expected.sort();
        assert_eq!(names, expected, "6 days before and today's are kept");

        // A line goes into the day's file, appended.
        let at = UNIX_EPOCH + Duration::from_secs(u64::try_from(day).unwrap() * 86_400 + 3600);
        ring.write_file_at("info", "hello", at);
        ring.write_file_at("debug", "detail", at);
        let text = fs::read_to_string(dir.join(file_name(day))).unwrap();
        let stamp = rfc3339(at);
        assert_eq!(text, format!("{stamp} INFO  hello\n{stamp} DEBUG detail\n"));
        // The next day starts a new file and deletes the oldest kept one.
        let next = at + Duration::from_secs(86_400);
        ring.write_file_at("info", "tomorrow", next);
        assert!(dir.join(file_name(day + 1)).exists());
        assert!(!dir.join(file_name(day - 6)).exists());
        // 0 days: no files at all.
        ring.configure(false, 0, Some(dir.clone()));
        ring.write_file_at("info", "nothing", next + Duration::from_secs(86_400));
        assert!(!dir.join(file_name(day + 2)).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_daily_file_is_read_in_parts_of_whole_lines() {
        let dir = std::env::temp_dir().join(format!("blueteeth-days-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let ring = LogRing::default();
        assert!(ring.days().is_empty());
        ring.configure(false, 7, Some(dir.clone()));
        let now = SystemTime::now();
        let long = "x".repeat(1000);
        for i in 0..300 {
            ring.write_file_at("info", &format!("{i} {long}"), now);
        }
        let days = ring.days();
        assert_eq!(days.len(), 1);
        let (date, size) = &days[0];
        let (first, next) = ring.day_part(date, 0).unwrap();
        assert!(first.ends_with('\n') && first.len() as u64 <= DAY_PART);
        let (rest, end) = ring.day_part(date, next.unwrap()).unwrap();
        assert_eq!(end, None);
        assert_eq!((first.len() + rest.len()) as u64, *size);
        assert!(rest.contains(" 299 x"));
        for bad in ["../secrets", "2026-12-1/", "1999-01-01", ""] {
            assert!(ring.day_part(bad, 0).is_none(), "{bad}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_being_written_is_read_in_whole_lines() {
        let path =
            std::env::temp_dir().join(format!("blueteeth-node-log-{}.log", std::process::id()));
        fs::write(&path, "[pair] one\n[pair] tw").unwrap();
        let first = file_part(&path, 0).unwrap();
        assert_eq!(first.text, "[pair] one\n");
        assert_eq!((first.end, first.more, first.size), (11, false, 20));
        fs::write(&path, "[pair] one\n[pair] two\n").unwrap();
        assert_eq!(file_part(&path, first.end).unwrap().text, "[pair] two\n");
        // Long: in parts that join up to the whole.
        let long = "a line of it\n".repeat(30_000);
        fs::write(&path, &long).unwrap();
        let (mut all, mut from) = (String::new(), 0);
        loop {
            let part = file_part(&path, from).unwrap();
            assert!(part.text.ends_with('\n'));
            all += &part.text;
            from = part.end;
            if !part.more {
                break;
            }
        }
        assert_eq!(all, long);
        // Started afresh: the size says so.
        fs::write(&path, "new\n").unwrap();
        let after = file_part(&path, from).unwrap();
        assert_eq!((after.text.as_str(), after.size), ("", 4));
        let _ = fs::remove_file(&path);
        assert_eq!(file_part(&path, 0), None);
    }

    #[test]
    fn control_characters_cant_forge_lines() {
        assert!(matches!(
            escape_controls("Pro Controller"),
            Cow::Borrowed(_)
        ));
        assert_eq!(
            escape_controls("Pad\n2026-12-16T00:00:00Z ERROR forged\r\t\u{1b}[31m\u{7f}\u{85}\u{2028}\u{2029}é"),
            "Pad\\n2026-12-16T00:00:00Z ERROR forged\\r\\t\\u{1b}[31m\\u{7f}\\u{85}\\u{2028}\\u{2029}é"
        );
        let ring = LogRing::default();
        ring.push("info", "node A: Evil\nnode B: forged".into());
        let lines = ring.after(0);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "node A: Evil\\nnode B: forged");

        let dir =
            std::env::temp_dir().join(format!("blueteeth-logs-escape-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        ring.configure(false, 1, Some(dir.clone()));
        let at = SystemTime::now();
        ring.write_file_at("info", "Evil\r\n2026 ERROR forged\u{2028}x", at);
        let text = fs::read_to_string(dir.join(file_name(day_of(at)))).unwrap();
        assert_eq!(text.lines().count(), 1, "{text:?}");
        assert!(
            text.ends_with("INFO  Evil\\r\\n2026 ERROR forged\\u{2028}x\n"),
            "{text:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detail_keeps_debug_lines() {
        let ring = LogRing::default();
        let debug = Metadata::builder()
            .level(Level::Debug)
            .target("blueteeth::profile")
            .build();
        let other = Metadata::builder()
            .level(Level::Info)
            .target("hyper")
            .build();
        assert!(!kept(&debug, ring.detailed()));
        ring.configure(true, 0, None);
        assert!(kept(&debug, ring.detailed()));
        assert!(!kept(&other, true), "only the service's own lines");
        assert_eq!(level_name(Level::Debug), "debug");
    }

    #[test]
    fn waiting_returns_at_once_when_lines_exist() {
        let ring = LogRing::default();
        ring.push("info", "a".into());
        assert_eq!(ring.wait_after(0, Duration::from_secs(5)).len(), 1);
        assert!(ring.wait_after(1, Duration::from_millis(10)).is_empty());
    }
}
