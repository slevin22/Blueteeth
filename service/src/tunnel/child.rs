//! A node that is a program this service starts: a PC's own Bluetooth
//! adapter, driven by `firmware/pc` (docs/pc-adapter-plan.md §3).
//!
//! One copy of the program runs per adapter. Its standard input and output
//! carry plain tunnel frames (protocol/tunnel.md), so nothing but this
//! service can talk to it and it needs no key. [`load`] reads which
//! adapters to run, [`start`] starts one and gives its tunnel, and
//! [`after_exit`] with [`Backoff`] say when to start it again.
//!
//! A pipe has no read timeout, and [`LinkReader`] needs reads that return:
//! a thread reads the program's output and hands it over a channel.

// =============================================================================
// Imports
// =============================================================================

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::link::{self, LinkReader, LinkWriter};

// =============================================================================
// Constants
// =============================================================================

/// The file listing the adapters, beside the settings file. Missing: none.
pub const ADAPTERS_FILE: &str = "adapters.toml";

/// Reads return at least this often, as on the other links.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

/// Bytes read from the program at a time.
const CHUNK: usize = 512;

/// The first wait before starting a program again; doubled each time.
pub const FIRST_DELAY: Duration = Duration::from_secs(1);

/// The longest wait before starting a program again.
pub const LONGEST_DELAY: Duration = Duration::from_secs(60);

/// A program that ran this long was working: the next wait is the first
/// one again.
pub const SETTLED: Duration = Duration::from_secs(30);

/// How long a program has to end once its input is closed, before it is
/// killed (it switches its radio off first).
const END_WAIT: Duration = Duration::from_secs(10);

/// The program's exit codes (`firmware/pc/README.md`).
const EXIT_USAGE: i32 = 2;
/// See [`EXIT_USAGE`]: the service asked for a restart.
pub const EXIT_RESTART: i32 = 8;
/// See [`EXIT_USAGE`]: the adapter has another chip than its USB ID stands
/// for.
pub const EXIT_CHIP: i32 = 9;

// =============================================================================
// Types
// =============================================================================

/// One adapter to run as a node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Adapter {
    /// The node program (`blueteeth-pc`, the tunnel variant).
    pub program: PathBuf,
    /// The adapter's device path. Always named: two adapters of one model
    /// share a USB ID, and the program never picks one itself.
    pub device: String,
    /// Its own data folder (pairings, settings); never shared between
    /// adapters.
    pub data: PathBuf,
    /// The folder with the adapter's firmware files.
    pub firmware: PathBuf,
    /// Where the program writes its text. Without it the text is dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<PathBuf>,
    /// Stopped from the window: kept set up, but not run.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stopped: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_false(value: &bool) -> bool {
    !*value
}

/// The adapters file.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AdaptersFile {
    #[serde(default)]
    adapter: Vec<Adapter>,
}

/// Why an adapter's program can't be used.
#[derive(Debug, Error)]
pub enum ChildError {
    /// The adapters file can't be read.
    #[error("can't read {path}: {source}")]
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// The adapters file isn't valid.
    #[error("{path}: {source}")]
    Parse {
        /// The file.
        path: PathBuf,
        /// Why.
        source: Box<toml::de::Error>,
    },
    /// The adapters file can't be written.
    #[error("can't write {path}: {source}")]
    Write {
        /// The file.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// The program can't be started.
    #[error("can't start {program}: {source}")]
    Start {
        /// The program.
        program: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// The program started without its pipes (never expected).
    #[error("the node program has no pipes")]
    NoPipes,
}

/// What to do once a program has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Start it again at once: the service asked for the restart.
    Now,
    /// Start it again after [`Backoff::next`].
    Later,
    /// Don't: starting it again can't help until the owner changes
    /// something.
    Never(&'static str),
}

/// The growing wait between starts of one program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backoff {
    delay: Duration,
}

/// A started program. Dropping it without [`Running::end`] kills it.
#[derive(Debug)]
pub struct Running {
    child: Child,
    said: Said,
}

/// The last lines the program wrote to its standard error: why it ended,
/// when it ended before opening its log (a folder or file it can't use).
#[derive(Debug, Clone, Default)]
pub struct Said(Arc<Mutex<Vec<String>>>);

/// How many of its last lines are kept, and how long each may be.
const SAID_LINES: usize = 4;
const SAID_LINE_MAX: usize = 300;

impl Said {
    /// The lines kept, oldest first.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.0.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// Reads the program's standard error to its end, keeping the last
    /// lines; a thread, so the program never stalls on a full pipe.
    fn collect(&self, from: impl Read + Send + 'static) {
        let said = self.clone();
        let spawned = thread::Builder::new()
            .name("node-stderr".into())
            .spawn(move || {
                for line in BufReader::new(from).lines() {
                    let Ok(line) = line else { break };
                    let line: String = line.trim().chars().take(SAID_LINE_MAX).collect();
                    if line.is_empty() {
                        continue;
                    }
                    if let Ok(mut lines) = said.0.lock() {
                        if lines.len() == SAID_LINES {
                            lines.remove(0);
                        }
                        lines.push(line);
                    }
                }
            });
        drop(spawned);
    }
}

/// The program's output, read by a thread so that reads time out.
struct PipeRead {
    chunks: Receiver<Vec<u8>>,
    /// The chunk being handed out, and how much of it has been.
    rest: Vec<u8>,
    taken: usize,
}

// =============================================================================
// Helpers
// =============================================================================

/// Reads `source` on its own thread until it ends or fails.
fn pipe_read(source: impl Read + Send + 'static) -> io::Result<PipeRead> {
    let (send, chunks) = mpsc::channel();
    let mut source = source;
    thread::Builder::new()
        .name("adapter-output".into())
        .spawn(move || {
            let mut buffer = [0; CHUNK];
            loop {
                match source.read(&mut buffer) {
                    Ok(0) | Err(_) => return, // the program ended
                    Ok(count) => {
                        if send.send(buffer[..count].to_vec()).is_err() {
                            return; // nobody reads any more
                        }
                    }
                }
            }
        })?;
    Ok(PipeRead {
        chunks,
        rest: Vec::new(),
        taken: 0,
    })
}

impl Read for PipeRead {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.taken >= self.rest.len() {
            self.rest = match self.chunks.recv_timeout(READ_TIMEOUT) {
                Ok(chunk) => chunk,
                Err(RecvTimeoutError::Timeout) => return Err(ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        ErrorKind::BrokenPipe,
                        "the node program ended",
                    ))
                }
            };
            self.taken = 0;
        }
        let left = self.rest.get(self.taken..).unwrap_or_default();
        let count = left.len().min(buffer.len());
        if let (Some(to), Some(from)) = (buffer.get_mut(..count), left.get(..count)) {
            to.copy_from_slice(from);
        }
        self.taken += count;
        Ok(count)
    }
}

/// No console window for the program when the service has none.
#[cfg(windows)]
fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_window(_command: &mut Command) {}

// =============================================================================
// Public API
// =============================================================================

/// The adapters to run, from `path`. A missing file means none.
///
/// # Errors
/// [`ChildError::Read`] or [`ChildError::Parse`] if the file is there but
/// can't be used.
pub fn load(path: &Path) -> Result<Vec<Adapter>, ChildError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(ChildError::Read {
                path: path.to_owned(),
                source,
            })
        }
    };
    let file: AdaptersFile = toml::from_str(&text).map_err(|source| ChildError::Parse {
        path: path.to_owned(),
        source: Box::new(source),
    })?;
    Ok(file.adapter)
}

/// Writes `adapters` to `path` (the window's Bluetooth adapters page), by
/// way of a file beside it, so the service never reads half a file.
///
/// # Errors
/// [`ChildError::Write`] if the file can't be written.
pub fn save(path: &Path, adapters: &[Adapter]) -> Result<(), ChildError> {
    let failed = |source| ChildError::Write {
        path: path.to_owned(),
        source,
    };
    let file = AdaptersFile {
        adapter: adapters.to_vec(),
    };
    let body = toml::to_string(&file).map_err(|e| failed(io::Error::other(e)))?;
    let text = format!(
        "# This computer's own Bluetooth adapters, run as software nodes.\n\
         # Written by the window's Bluetooth adapters page; the service\n\
         # notices changes within a few seconds.\n\n{body}"
    );
    let temporary = path.with_extension("toml.new");
    std::fs::write(&temporary, text).map_err(failed)?;
    std::fs::rename(&temporary, path).map_err(failed)
}

impl Adapter {
    /// The program's arguments. The connect method and the test options
    /// are never given: the tunnel variant refuses them.
    #[must_use]
    pub fn arguments(&self) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = vec![
            "--tunnel".into(),
            "--adapter".into(),
            self.device.clone().into(),
            "--data".into(),
            self.data.clone().into(),
            "--firmware".into(),
            self.firmware.clone().into(),
        ];
        if let Some(log) = &self.log {
            arguments.push("--log".into());
            arguments.push(log.clone().into());
        }
        arguments
    }
}

/// Starts an adapter's program and gives its tunnel. The node answers once
/// its radio is up, which can take several seconds.
///
/// # Errors
/// [`ChildError::Start`] if the program can't be started.
pub fn start(adapter: &Adapter) -> Result<(LinkReader, LinkWriter, Running), ChildError> {
    let mut command = Command::new(&adapter.program);
    command
        .args(adapter.arguments())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Its text goes to its log file once it's open; before that (or
        // without one) here, read by a thread (`Said`).
        .stderr(Stdio::piped());
    hide_window(&mut command);
    let failed = |source| ChildError::Start {
        program: adapter.program.clone(),
        source,
    };
    let mut child = command.spawn().map_err(failed)?;
    let said = Said::default();
    if let Some(stderr) = child.stderr.take() {
        said.collect(stderr);
    }
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        let mut running = Running {
            child,
            said: said.clone(),
        };
        running.kill();
        return Err(ChildError::NoPipes);
    };
    let reader = match pipe_read(output) {
        Ok(reader) => reader,
        Err(source) => {
            let mut running = Running {
                child,
                said: said.clone(),
            };
            running.kill();
            return Err(failed(source));
        }
    };
    let (reader, writer) = link::from_pipes(reader, input);
    Ok((
        reader,
        writer,
        Running {
            child,
            said: said.clone(),
        },
    ))
}

/// What to do after the program ended with `code` (`None`: killed, or it
/// never started).
#[must_use]
pub fn after_exit(code: Option<i32>) -> Next {
    match code {
        Some(EXIT_RESTART) => Next::Now,
        Some(EXIT_USAGE) => Next::Never("it refused its arguments"),
        Some(EXIT_CHIP) => Next::Never("the adapter has a chip it doesn't support"),
        // The adapter missing or unplugged, a second copy still ending, a
        // folder that can't be used yet, a radio that failed: all may pass.
        _ => Next::Later,
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self { delay: FIRST_DELAY }
    }
}

impl Backoff {
    /// How long to wait before the next start, after a run of `ran_for`.
    pub fn next(&mut self, ran_for: Duration) -> Duration {
        if ran_for >= SETTLED {
            self.delay = FIRST_DELAY;
        }
        let wait = self.delay;
        self.delay = (self.delay * 2).min(LONGEST_DELAY);
        wait
    }
}

impl Running {
    /// What the program wrote to its standard error (see [`Said`]).
    #[must_use]
    pub fn said(&self) -> Said {
        self.said.clone()
    }

    /// The program's exit code if it has ended already.
    pub fn ended(&mut self) -> Option<Option<i32>> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status.code()),
            Ok(None) => None,
            Err(_) => Some(None),
        }
    }

    /// Waits for the program to end, which it does once its input is
    /// closed (drop the tunnel's writer first), and kills it if it hasn't
    /// in time. Its exit code, if it ended by itself.
    pub fn end(mut self) -> Option<i32> {
        let deadline = Instant::now() + END_WAIT;
        loop {
            if let Some(code) = self.ended() {
                return code;
            }
            if Instant::now() >= deadline {
                self.kill();
                return None;
            }
            thread::sleep(READ_TIMEOUT);
        }
    }

    fn kill(&mut self) {
        // Already gone is fine; it is waited for so no process is left.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.ended().is_none() {
            self.kill();
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn the_adapters_file_lists_what_to_run() {
        let dir = std::env::temp_dir().join(format!("blueteeth-child-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(ADAPTERS_FILE);
        assert!(load(&path).unwrap().is_empty(), "no file: no adapters");

        std::fs::write(
            &path,
            "[[adapter]]\nprogram = 'C:\\bt\\blueteeth-pc.exe'\ndevice = 'usb-1'\n\
             data = 'C:\\bt\\one'\nfirmware = 'C:\\bt\\fw'\n\n\
             [[adapter]]\nprogram = 'C:\\bt\\blueteeth-pc.exe'\ndevice = 'usb-2'\n\
             data = 'C:\\bt\\two'\nfirmware = 'C:\\bt\\fw'\nlog = 'C:\\bt\\two\\node.log'\n",
        )
        .unwrap();
        let adapters = load(&path).unwrap();
        assert_eq!(adapters.len(), 2);
        let text = |a: &Adapter| -> Vec<String> {
            a.arguments()
                .iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            text(&adapters[0]),
            [
                "--tunnel",
                "--adapter",
                "usb-1",
                "--data",
                "C:\\bt\\one",
                "--firmware",
                "C:\\bt\\fw"
            ]
        );
        assert_eq!(
            text(&adapters[1])[7..],
            ["--log", "C:\\bt\\two\\node.log"],
            "the log only when given"
        );

        // A misspelt key is an error, not an adapter started with a default.
        std::fs::write(&path, "[[adapter]]\nprogam = 'x'\n").unwrap();
        assert!(matches!(load(&path), Err(ChildError::Parse { .. })));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_follows_each_exit_code() {
        assert_eq!(after_exit(Some(8)), Next::Now, "the service's own restart");
        assert!(matches!(after_exit(Some(2)), Next::Never(_)));
        assert!(matches!(after_exit(Some(9)), Next::Never(_)));
        for code in [
            Some(0),
            Some(1),
            Some(3),
            Some(4),
            Some(5),
            Some(6),
            Some(7),
            None,
        ] {
            assert_eq!(after_exit(code), Next::Later, "{code:?}");
        }
    }

    #[test]
    fn the_wait_grows_and_starts_over_after_a_good_run() {
        let mut backoff = Backoff::default();
        let short = Duration::from_secs(2);
        let waits: Vec<u64> = (0..8).map(|_| backoff.next(short).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(backoff.next(SETTLED), FIRST_DELAY);
        assert_eq!(backoff.next(short), FIRST_DELAY * 2);
    }

    #[test]
    fn output_is_read_with_a_timeout_and_its_end_is_an_error() {
        /// Gives its bytes, then blocks as an open pipe would until told
        /// to end.
        struct Held(Cursor<Vec<u8>>, Receiver<()>);
        impl Read for Held {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                match self.0.read(buffer)? {
                    0 => {
                        let _ = self.1.recv();
                        Ok(0)
                    }
                    count => Ok(count),
                }
            }
        }
        let (end, ended) = mpsc::channel();
        let bytes: Vec<u8> = (0..=255).cycle().take(CHUNK + 100).collect();
        let mut reader = pipe_read(Held(Cursor::new(bytes.clone()), ended)).unwrap();
        let mut got = Vec::new();
        let mut small = [0; 7]; // smaller than a chunk: nothing may be lost
        while got.len() < bytes.len() {
            match reader.read(&mut small) {
                Ok(count) => got.extend_from_slice(&small[..count]),
                Err(e) => assert_eq!(e.kind(), ErrorKind::TimedOut),
            }
        }
        assert_eq!(got, bytes);
        assert_eq!(
            reader.read(&mut small).unwrap_err().kind(),
            ErrorKind::TimedOut,
            "open but quiet"
        );
        end.send(()).unwrap();
        let ended = loop {
            match reader.read(&mut small) {
                Err(e) if e.kind() == ErrorKind::TimedOut => {}
                other => break other,
            }
        };
        assert_eq!(ended.unwrap_err().kind(), ErrorKind::BrokenPipe);
    }

    #[test]
    fn the_last_lines_the_program_said_are_kept() {
        let text = "one\n\ntwo\nthree\nfour\nfive: can't open the log\n";
        let said = Said::default();
        said.collect(io::Cursor::new(text.as_bytes().to_vec()));
        let deadline = Instant::now() + Duration::from_secs(5);
        while said.lines().last().map(String::as_str) != Some("five: can't open the log") {
            assert!(Instant::now() < deadline, "not read: {:?}", said.lines());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            said.lines(),
            ["two", "three", "four", "five: can't open the log"]
        );
    }

    #[test]
    fn saved_adapters_load_again() {
        let dir = std::env::temp_dir().join(format!("blueteeth-child-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(ADAPTERS_FILE);
        let adapters = vec![
            Adapter {
                program: PathBuf::from(
                    r"C:\Program Files\Blueteeth\software-node\blueteeth-pc.exe",
                ),
                device: r"\\?\usb#vid_2c0a&pid_8761#0001#{a5dcbf10-6530-11d2-901f-00c04fb951ed}"
                    .into(),
                data: PathBuf::from(r"C:\ProgramData\Blueteeth\adapter-1"),
                firmware: PathBuf::from(r"C:\Program Files\Blueteeth\software-node"),
                log: Some(PathBuf::from(
                    r"C:\ProgramData\Blueteeth\logs\adapter-1.log",
                )),
                stopped: false,
            },
            Adapter {
                program: PathBuf::from("blueteeth-pc"),
                device: "second".into(),
                data: PathBuf::from("data"),
                firmware: PathBuf::from("fw"),
                log: None,
                stopped: true,
            },
        ];
        save(&path, &adapters).unwrap();
        assert_eq!(load(&path).unwrap(), adapters);
        save(&path, &[]).unwrap();
        assert!(load(&path).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
