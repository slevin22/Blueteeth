//! This computer's own Bluetooth adapters as nodes: a program for each
//! (docs/software-node.md), started again when it ends.

use std::collections::HashMap;
use std::error::Error;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use blueteeth::computers;
use blueteeth::server::Server;
use blueteeth::tunnel::child;
use blueteeth::tunnel::link;
use blueteeth::web::model::Link;
use log::{info, warn};

use crate::active::{claim, usb_contact, ActiveNodes};
use crate::options::Options;
use crate::session::run_fenced;
use crate::usb_nodes::{serial_number_from_board, warn_once};

/// How long an adapter's program has, from its start, to answer the first
/// fence: it answers once its radio is up (loading the adapter's firmware
/// takes a few seconds), or after 5 s without one.
const ADAPTER_START_WAIT: Duration = Duration::from_secs(20);

/// One adapter's runner, as the watcher keeps it.
struct AdapterRunner {
    /// Set to have it end its program and not start it again.
    quit: Arc<AtomicBool>,
    /// Set to have it end its program and start it again at once.
    restart: Arc<AtomicBool>,
    /// The running node's stop flag, while it runs as a node.
    node_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    /// Its thread: finished once it gave up on the program.
    thread: thread::JoinHandle<()>,
}

impl AdapterRunner {
    fn stop_node(&self) {
        if let Ok(stop) = self.node_stop.lock() {
            if let Some(stop) = stop.as_ref() {
                stop.store(true, Ordering::Relaxed);
            }
        }
    }

    fn quit(&self) {
        self.quit.store(true, Ordering::Relaxed);
        self.stop_node();
    }

    fn restart(&self) {
        self.restart.store(true, Ordering::Relaxed);
        self.stop_node();
    }
}

/// Runs this computer's own Bluetooth adapters as nodes
/// (docs/pc-adapter-plan.md): reads the adapters file every few seconds,
/// starts a runner for each new adapter, and ends the runners of adapters
/// that left it or were stopped, so the window's Adapters card needs no
/// restart; and restarts the ones the window asks for.
pub(crate) fn start_adapter_nodes(server: &Server, options: &Options, active: &ActiveNodes) {
    let Some(path) = blueteeth::web::adapters::adapters_path() else {
        return;
    };
    let (server, options, active) = (server.clone(), options.clone(), active.clone());
    let spawned = thread::Builder::new()
        .name("adapters".into())
        .spawn(move || watch_adapters(&path, &server, &options, &active));
    if let Err(e) = spawned {
        warn!("adapters: can't start: {e}");
    }
}

fn watch_adapters(path: &Path, server: &Server, options: &Options, active: &ActiveNodes) {
    use blueteeth::web::adapters::{note_status, take_restarts};
    let mut runners: HashMap<child::Adapter, AdapterRunner> = HashMap::new();
    let mut last_error = String::new();
    while !blueteeth::winservice::stopping() {
        match blueteeth::web::adapters::load(path) {
            Ok(adapters) => {
                last_error.clear();
                for adapter in adapters.iter().filter(|a| a.stopped) {
                    note_status(&adapter.device, "stopped");
                }
                let wanted: Vec<child::Adapter> =
                    adapters.into_iter().filter(|a| !a.stopped).collect();
                runners.retain(|adapter, runner| {
                    let keep = wanted.contains(adapter);
                    if !keep {
                        info!(
                            "adapters: {} left the adapters file or was stopped; ending it",
                            adapter_name(adapter)
                        );
                        runner.quit();
                    }
                    keep
                });
                // Restarts: a runner that gave up is replaced by a new one.
                for device in take_restarts() {
                    let found = runners
                        .iter()
                        .find(|(a, _)| a.device.eq_ignore_ascii_case(&device))
                        .map(|(a, r)| (a.clone(), r.thread.is_finished()));
                    match found {
                        Some((adapter, true)) => {
                            info!("{}: starting it again", adapter_name(&adapter));
                            runners.remove(&adapter);
                        }
                        Some((adapter, false)) => {
                            info!("{}: restarting it", adapter_name(&adapter));
                            if let Some(runner) = runners.get(&adapter) {
                                runner.restart();
                            }
                        }
                        None => {}
                    }
                }
                for adapter in wanted {
                    if runners.contains_key(&adapter) {
                        continue;
                    }
                    match spawn_adapter_runner(&adapter, server, options, active) {
                        Ok(runner) => {
                            runners.insert(adapter, runner);
                        }
                        Err(e) => warn!("adapters: can't start a thread: {e}"),
                    }
                }
            }
            Err(e) => {
                // Keep what runs; say so once per new fault.
                let text = e.to_string();
                if text != last_error {
                    warn!("adapters: {text}; nothing changed");
                    last_error = text;
                }
            }
        }
        let until = Instant::now() + blueteeth::web::adapters::WATCH_EVERY;
        while Instant::now() < until && !blueteeth::winservice::stopping() {
            thread::sleep(Duration::from_millis(250));
        }
    }
}

fn spawn_adapter_runner(
    adapter: &child::Adapter,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
) -> std::io::Result<AdapterRunner> {
    let name = adapter_name(adapter);
    let quit = Arc::new(AtomicBool::new(false));
    let restart = Arc::new(AtomicBool::new(false));
    let node_stop = Arc::new(Mutex::new(None));
    let flags = AdapterFlags {
        quit: quit.clone(),
        restart: restart.clone(),
        node_stop: node_stop.clone(),
    };
    let (server, options, active, a) = (
        server.clone(),
        options.clone(),
        active.clone(),
        adapter.clone(),
    );
    let thread = thread::Builder::new()
        .name(name.clone())
        .spawn(move || run_adapter(&name, &a, &server, &options, &active, &flags))?;
    Ok(AdapterRunner {
        quit,
        restart,
        node_stop,
        thread,
    })
}

/// An adapter's name in the log: its data folder's name ("adapter-…").
fn adapter_name(adapter: &child::Adapter) -> String {
    adapter.data.file_name().map_or_else(
        || "adapter".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// What the watcher asks of a runner (see [`AdapterRunner`]).
struct AdapterFlags {
    quit: Arc<AtomicBool>,
    restart: Arc<AtomicBool>,
    node_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl AdapterFlags {
    /// Whether the program should end now: quit, or restart.
    fn halt(&self) -> bool {
        self.quit.load(Ordering::Relaxed) || self.restart.load(Ordering::Relaxed)
    }
}

/// The node program's exit code in words (firmware/pc/README.md).
fn adapter_exit_text(code: Option<i32>) -> String {
    match code {
        None => "it was ended".into(),
        Some(0) => "it stopped".into(),
        Some(1) => "it failed".into(),
        Some(2) => "it refused its settings".into(),
        Some(3) => if cfg!(windows) {
            "it couldn't use the adapter (not plugged in, or not on WinUSB)".into()
        } else {
            "it couldn't use the adapter (not plugged in, or no permission to open it)".into()
        },
        Some(4) => "another copy already uses the adapter".into(),
        Some(5) => "its data folder, firmware files or log couldn't be used".into(),
        Some(6) => "the adapter was unplugged".into(),
        Some(7) => "its link to the service closed".into(),
        Some(child::EXIT_CHIP) => {
            "this adapter has another Bluetooth chip than its USB ID stands for (such as a newer version of the same product), and it isn't supported".into()
        }
        Some(code) => format!("exit code {code}"),
    }
}

/// Keeps one adapter's program running until the service stops or it is
/// asked to quit: started again at once after a restart (the service's or
/// the window's), otherwise after a growing wait, and not at all if it
/// refused its arguments (until the window restarts it).
fn run_adapter(
    name: &str,
    adapter: &child::Adapter,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
    flags: &AdapterFlags,
) {
    use blueteeth::web::adapters::note_status;
    let ended = || blueteeth::winservice::stopping() || flags.quit.load(Ordering::Relaxed);
    let mut backoff = child::Backoff::default();
    while !ended() {
        let began = Instant::now();
        note_status(&adapter.device, "starting");
        let (code, said) = run_adapter_once(name, adapter, server, options, active, flags);
        // Why it ended, in its own words, when it said anything (it does
        // when it can't start: a folder or file it can't use).
        let said = said.lines();
        let reason = said
            .last()
            .map(|l| format!(" (it said: {l})"))
            .unwrap_or_default();
        if code.is_some_and(|c| c != 0 && c != child::EXIT_RESTART) {
            for line in &said {
                info!("{name}: the program said: {line}");
            }
        }
        if flags.quit.load(Ordering::Relaxed) {
            info!("{name}: ended");
            note_status(&adapter.device, "stopped");
            return;
        }
        if flags.restart.swap(false, Ordering::Relaxed) {
            info!("{name}: restarted from the window");
            backoff = child::Backoff::default();
            continue;
        }
        match child::after_exit(code) {
            child::Next::Now => {}
            child::Next::Never(why) => {
                warn!("{name}: not started again: {why}; check the adapters file");
                note_status(
                    &adapter.device,
                    &format!("not started again: {}{reason}", adapter_exit_text(code)),
                );
                return;
            }
            child::Next::Later => {
                let wait = backoff.next(began.elapsed());
                info!(
                    "{name}: ended: {}; again in {} s",
                    adapter_exit_text(code),
                    wait.as_secs()
                );
                note_status(
                    &adapter.device,
                    &format!(
                        "ended: {}{reason}; trying again in {} s",
                        adapter_exit_text(code),
                        wait.as_secs()
                    ),
                );
                let until = Instant::now() + wait;
                while Instant::now() < until && !ended() && !flags.restart.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(250));
                }
                flags.restart.store(false, Ordering::Relaxed);
            }
        }
    }
}

/// One run of an adapter's program: started, fenced, asked who it is, then
/// run as that node, like a node on a serial port. Its exit code.
fn run_adapter_once(
    name: &str,
    adapter: &child::Adapter,
    server: &Server,
    options: &Options,
    active: &ActiveNodes,
    flags: &AdapterFlags,
) -> (Option<i32>, child::Said) {
    use blueteeth::web::adapters::{note_node, note_status};
    let (mut reader, mut writer, mut running) = match child::start(adapter) {
        Ok(started) => started,
        Err(e) => {
            warn_once(&format!("{name}: {e}"));
            note_status(&adapter.device, &format!("can't start the program: {e}"));
            return (None, child::Said::default());
        }
    };
    let said = running.said();
    let deadline = Instant::now() + ADAPTER_START_WAIT;
    while let Err(e) = link::fence(&mut reader, &mut writer) {
        if running.ended().is_some() || Instant::now() >= deadline || flags.halt() {
            info!("{name}: no answer from the program: {e}");
            drop(writer);
            return (running.end(), said);
        }
    }
    let serial: String = serial_number_from_board(&mut reader)
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(32)
        .collect();
    if serial.is_empty() || computers::is_computer_id(&serial) {
        warn_once(&format!("{name}: it gave no usable serial number; ignored"));
        drop(writer);
        return (running.end(), said);
    }
    note_node(&adapter.device, &serial);
    let Some(claimed) = claim(active, &serial, Link::Usb) else {
        warn_once(&format!(
            "{name}: node {serial} is running already; two adapters may share an address"
        ));
        note_status(&adapter.device, "its node is running already elsewhere");
        drop(writer);
        return (running.end(), said);
    };
    // The watcher ends the node through this when the adapter leaves the
    // file, is stopped or is restarted.
    if let Ok(mut slot) = flags.node_stop.lock() {
        *slot = Some(claimed.stop.clone());
    }
    if flags.halt() {
        claimed.stop.store(true, Ordering::Relaxed);
    }
    // Again from the start: run_fenced wants the node's HELLO and device list.
    let result = link::fence(&mut reader, &mut writer)
        .map_err(Box::<dyn Error>::from)
        .and_then(|stats| {
            info!("node {serial}: found ({name})");
            note_status(&adapter.device, "running");
            options.shared.model().node_found(&serial, Link::Usb);
            usb_contact(options, &serial);
            options.shared.model().node_via(&serial, "adapter", None);
            // Takes the reader and the writer: the program's input closes
            // when the session ends, which is how it is told to stop.
            let result = run_fenced(
                &serial,
                (reader, writer),
                stats,
                server,
                options,
                &claimed.stop,
            );
            options.shared.model().node_stopped(&serial);
            usb_contact(options, &serial);
            result
        });
    match result {
        Ok(()) => info!("node {serial}: stopped"),
        Err(e) => warn!("node {serial}: stopped: {e}"),
    }
    if let Ok(mut slot) = flags.node_stop.lock() {
        *slot = None;
    }
    drop(claimed);
    (running.end(), said)
}
