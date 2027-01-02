//! The window's Bluetooth adapters page (docs/pc-adapter-plan.md §12): this
//! PC's own supported adapters, which the owner can run as software nodes.
//!
//! Using one: if it isn't on the WinUSB driver yet, `blueteeth-winusb`
//! (beside the node program, firmware/pc/winusb) gives it Windows' WinUSB
//! driver with a driver package signed on this PC; then the adapter is added
//! to the adapters file, which the service watches. Stopping: the adapter
//! leaves the file, and, if asked, gets Windows' own driver back.
//!
//! On Linux nothing is installed: the node program takes the adapter from
//! Linux's own Bluetooth driver while it runs, and gives it back when it is
//! no longer used (`blueteeth-pc --give-back`).
//!
//! From this PC's window or, in a cluster, another server's, which passes it on
//! (`GET /api/v1/computers/<id>/adapters`, `web::computers`). Never from a phone
//! (lan::local_only): it installs a driver.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc, Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::logs::{file_part, FilePart};
use super::{settings, Shared};
use crate::tunnel::child::{self, Adapter};

/// The software node's folder in the installed program's folder: the node
/// program, the driver helper and the adapter's firmware files.
pub const SOFTWARE_NODE_DIR: &str = "software-node";
/// Where the Linux package has that folder.
const LINUX_SOFTWARE_NODE_DIR: &str = "/usr/libexec/blueteeth/software-node";
/// The node program.
pub const NODE_PROGRAM: &str = if cfg!(windows) {
    "blueteeth-pc.exe"
} else {
    "blueteeth-pc"
};
/// The program that lists adapters and changes their driver. On Linux the
/// node program does both.
pub const DRIVER_HELPER: &str = if cfg!(windows) {
    "blueteeth-winusb.exe"
} else {
    NODE_PROGRAM
};
/// Its commands: list the adapters, and give one its own driver back.
const HELPER_LIST: &str = if cfg!(windows) { "list" } else { "--list-json" };
const HELPER_GIVE_BACK: &str = if cfg!(windows) {
    "uninstall"
} else {
    "--give-back"
};
/// The driver the node needs.
const WINUSB: &str = "WinUSB";
/// How long the service takes to end an adapter's program once it has left
/// the adapters file: noticed within [`WATCH_EVERY`], then up to 10 s.
const PROGRAM_END_WAIT: Duration = Duration::from_secs(15);
/// How long the driver helper may take: Windows can be slow with a driver.
const HELPER_LIMIT: Duration = Duration::from_secs(5 * 60);
/// What the node program adds to the name of a log it sets aside
/// (`PC_STORAGE_LOG_OLD`, `firmware/pc/pc_storage_windows.c`).
const LOG_SET_ASIDE: &str = ".old";
/// How often the service reads the adapters file.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);

/// One adapter the helper found.
#[derive(Debug, Clone, Deserialize)]
struct Found {
    device_id: String,
    description: String,
    driver: String,
    path: String,
}

/// The page's one job at a time: using or stopping an adapter.
#[derive(Debug, Clone)]
struct Job {
    key: String,
    doing: &'static str,
    /// `None` while it runs; then what happened, and whether it worked.
    result: Option<(bool, String)>,
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);

/// What the service's runner says about each adapter, by device path (lower
/// case): the node it runs, and how its program is doing.
#[derive(Debug, Clone, Default)]
struct RunnerNote {
    node: Option<String>,
    status: String,
}

static NOTES: Mutex<Option<HashMap<String, RunnerNote>>> = Mutex::new(None);

/// Adapters the window asked to restart (device paths), for the service's
/// adapter watcher.
static RESTARTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn with_note(device: &str, change: impl FnOnce(&mut RunnerNote)) {
    if let Ok(mut notes) = NOTES.lock() {
        change(
            notes
                .get_or_insert_with(HashMap::new)
                .entry(device.to_ascii_lowercase())
                .or_default(),
        );
    }
}

/// The service's runner: the adapter at `device` runs node `serial`.
pub fn note_node(device: &str, serial: &str) {
    with_note(device, |n| n.node = Some(serial.to_owned()));
}

/// The service's runner: how the adapter's program is doing, in a few words
/// the window shows ("running", "not started again: …").
pub fn note_status(device: &str, status: &str) {
    with_note(device, |n| status.clone_into(&mut n.status));
}

fn note_of(device: &str) -> RunnerNote {
    NOTES
        .lock()
        .ok()
        .and_then(|n| n.as_ref()?.get(&device.to_ascii_lowercase()).cloned())
        .unwrap_or_default()
}

fn node_of(device: &str) -> Option<String> {
    note_of(device).node
}

/// For the service's adapter watcher: the adapters (device paths) asked to
/// restart since it last looked.
#[must_use]
pub fn take_restarts() -> Vec<String> {
    RESTARTS
        .lock()
        .map(|mut r| std::mem::take(&mut *r))
        .unwrap_or_default()
}

impl Found {
    /// Whether using it takes nothing from this computer's own Bluetooth:
    /// on Windows it has the WinUSB driver, on Linux none (or `usbfs`: a
    /// program has it, its own node).
    fn is_ready(&self) -> bool {
        if cfg!(windows) {
            self.driver.eq_ignore_ascii_case(WINUSB)
        } else {
            self.driver.is_empty() || self.driver == "usbfs"
        }
    }
}

/// The software node's folder: beside the running service, or on Linux where
/// the package puts it.
fn software_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let beside = exe.parent()?.join(SOFTWARE_NODE_DIR);
    if cfg!(windows) || beside.is_dir() {
        return Some(beside);
    }
    Some(PathBuf::from(LINUX_SOFTWARE_NODE_DIR))
}

/// The service's own folder (`%ProgramData%\Blueteeth`), private to it.
fn service_dir() -> Option<PathBuf> {
    settings::default_path()?.parent().map(Path::to_path_buf)
}

/// The adapters file the service reads.
#[must_use]
pub fn adapters_path() -> Option<PathBuf> {
    Some(service_dir()?.join(child::ADAPTERS_FILE))
}

/// The page's short name for an adapter, from its device path: the path
/// itself names its serial number and never leaves the service.
#[must_use]
pub fn key(path: &str) -> String {
    let hash = Sha256::digest(path.to_ascii_lowercase().as_bytes());
    crate::hex::encode(&hash[..6])
}

/// Runs the driver helper with `arguments`: the lines it gave before its
/// last one, or why it failed.
fn run_helper(arguments: &[&OsStr]) -> Result<Vec<Value>, String> {
    let helper = software_dir()
        .map(|dir| dir.join(DRIVER_HELPER))
        .filter(|p| p.is_file())
        .ok_or("the software node isn't installed")?;
    let mut command = Command::new(&helper);
    command.args(arguments);
    #[cfg(windows)]
    {
        use crate::wake::CREATE_NO_WINDOW;
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // Not ended if it takes too long: it may be changing a driver.
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("driver helper".into())
        .spawn(move || tx.send(command.output()))
        .map_err(|e| format!("can't run {DRIVER_HELPER}: {e}"))?;
    let output = rx
        .recv_timeout(HELPER_LIMIT)
        .map_err(|_| format!("{DRIVER_HELPER} hasn't finished in five minutes"))?
        .map_err(|e| format!("can't run {DRIVER_HELPER}: {e}"))?;
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        if !line.trim().is_empty() {
            info!("adapters: {DRIVER_HELPER}: {}", line.trim());
        }
    }
    let mut lines: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let last = lines.pop().unwrap_or(Value::Null);
    if last["ok"] == true {
        return Ok(lines);
    }
    let error = last["error"].as_str().unwrap_or("it gave no answer");
    Err(match last["detail"].as_str() {
        Some(detail) => format!("{error} ({detail})"),
        None => error.to_owned(),
    })
}

fn found_adapters() -> Result<Vec<Found>, String> {
    Ok(run_helper(&[OsStr::new(HELPER_LIST)])?
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

/// The adapters in the file at `path`. The Windows service runs as SYSTEM, so
/// it runs only the node program it was installed with, whatever program the
/// file names: one of a Blueteeth that was installed elsewhere before, or one
/// of somebody else's. Run as a program, or on Linux, where the service has no
/// more rights than the file's owner, the file's program is used.
///
/// # Errors
/// As [`child::load`].
pub fn load(path: &Path) -> Result<Vec<Adapter>, child::ChildError> {
    let mut adapters = child::load(path)?;
    if cfg!(windows) && crate::winservice::as_service() {
        // Without the program's folder nothing is run.
        let software = software_dir().ok_or_else(|| child::ChildError::Start {
            program: NODE_PROGRAM.into(),
            source: std::io::ErrorKind::NotFound.into(),
        })?;
        for adapter in &mut adapters {
            use_installed(adapter, &software);
        }
    }
    Ok(adapters)
}

/// Has `adapter` run the node program in `software`, with the adapter's
/// firmware files there if it used those beside its program.
fn use_installed(adapter: &mut Adapter, software: &Path) {
    static SAID: Once = Once::new();
    let program = software.join(NODE_PROGRAM);
    if adapter.program == program {
        return;
    }
    SAID.call_once(|| {
        warn!(
            "adapters: the adapters file names the program {}; the service only runs the one it \
             was installed with, {}",
            adapter.program.display(),
            program.display()
        );
    });
    if adapter.program.parent() == Some(adapter.firmware.as_path()) {
        software.clone_into(&mut adapter.firmware);
    }
    adapter.program = program;
}

fn configured() -> Vec<Adapter> {
    let Some(path) = adapters_path() else {
        return Vec::new();
    };
    load(&path).unwrap_or_else(|e| {
        warn!("adapters: {e}");
        Vec::new()
    })
}

/// Changes the adapters file by `change`, and writes it if that says so. One
/// at a time, and never over a file that can't be read.
fn change_file<T>(
    change: impl FnOnce(&mut Vec<Adapter>) -> Result<(T, bool), String>,
) -> Result<T, String> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = adapters_path().ok_or("can't find the program's folders")?;
    let mut adapters = load(&file).map_err(|e| e.to_string())?;
    let (answer, changed) = change(&mut adapters)?;
    if changed {
        child::save(&file, &adapters).map_err(|e| e.to_string())?;
    }
    Ok(answer)
}

/// The page: this PC's supported adapters, plugged in or listed in the
/// adapters file, and the job under way or last finished.
#[must_use]
pub fn page_json() -> Value {
    let found = match found_adapters() {
        Ok(found) => found,
        Err(e) => return json!({ "supported": false, "why": e }),
    };
    let listed = configured();
    let entry = |path: &str| {
        listed
            .iter()
            .find(|a| !path.is_empty() && a.device.eq_ignore_ascii_case(path))
    };
    let mut adapters: Vec<Value> = found
        .iter()
        .map(|f| {
            json!({
                "key": key(if f.path.is_empty() { &f.device_id } else { &f.path }),
                "description": f.description,
                "ready": f.is_ready(),
                "driver": f.driver,
                "used": entry(&f.path).is_some(),
                "stopped": entry(&f.path).is_some_and(|a| a.stopped),
                "node": node_of(&f.path),
                "status": entry(&f.path).map(|_| note_of(&f.path).status),
                "plugged_in": true,
            })
        })
        .collect();
    for adapter in &listed {
        if !found
            .iter()
            .any(|f| f.path.eq_ignore_ascii_case(&adapter.device))
        {
            adapters.push(json!({
                "key": key(&adapter.device),
                "description": "",
                "ready": true,
                "driver": "",
                "used": true,
                "stopped": adapter.stopped,
                "node": node_of(&adapter.device),
                "status": note_of(&adapter.device).status,
                "plugged_in": false,
            }));
        }
    }
    let job = JOB.lock().ok().and_then(|j| j.clone()).map(|j| {
        json!({
            "key": j.key,
            "doing": j.doing,
            "done": j.result.is_some(),
            "ok": j.result.as_ref().is_some_and(|r| r.0),
            "message": j.result.map(|r| r.1).unwrap_or_default(),
        })
    });
    json!({
        "supported": true,
        "system": if cfg!(windows) { "Windows" } else { "Linux" },
        "adapters": adapters,
        "job": job,
    })
}

/// The software nodes' own logs on this PC: the text each node program
/// writes, with the Bluetooth status codes the service's log doesn't have.
/// Each with its adapter's key, its node once that has run, its size, and
/// the size of the one set aside before it (0: none).
///
/// # Errors
/// As [`load`].
pub fn node_logs() -> Result<Vec<Value>, child::ChildError> {
    let size = |path: &Path| std::fs::metadata(path).map_or(0, |m| m.len());
    let logs = listed()?.into_iter().filter_map(|adapter| {
        let log = adapter.log?;
        Some(json!({
            "key": key(&adapter.device),
            "node": node_of(&adapter.device),
            "bytes": size(&log),
            "old_bytes": size(&set_aside(&log)),
        }))
    });
    Ok(logs.collect())
}

/// The part from byte `from` of the log of the software node on the adapter
/// `key_wanted`, or of the one set aside before it (`old`). `None` if there
/// is no such log.
///
/// # Errors
/// As [`load`].
pub fn node_log_part(
    key_wanted: &str,
    old: bool,
    from: u64,
) -> Result<Option<FilePart>, child::ChildError> {
    let log = listed()?
        .into_iter()
        .find(|a| key(&a.device) == key_wanted)
        .and_then(|a| a.log);
    Ok(log.and_then(|log| file_part(&if old { set_aside(&log) } else { log }, from)))
}

/// The adapters in the service's adapters file.
fn listed() -> Result<Vec<Adapter>, child::ChildError> {
    adapters_path().map_or_else(|| Ok(Vec::new()), |path| load(&path))
}

/// Where the node program sets a long log aside as it starts.
fn set_aside(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(LOG_SET_ASIDE);
    name.into()
}

/// Starts a job unless one is running.
fn start_job(
    key: &str,
    doing: &'static str,
    work: impl FnOnce() -> Result<String, String> + Send + 'static,
) -> Result<(), String> {
    {
        let mut job = JOB.lock().map_err(|_| "busy")?;
        if job.as_ref().is_some_and(|j| j.result.is_none()) {
            return Err("another adapter change is under way".into());
        }
        *job = Some(Job {
            key: key.to_owned(),
            doing,
            result: None,
        });
    }
    let spawned = thread::Builder::new()
        .name("adapter page".into())
        .spawn(move || {
            let result = work();
            match &result {
                Ok(text) => info!("adapters: {text}"),
                Err(e) => warn!("adapters: {e}"),
            }
            if let Ok(mut job) = JOB.lock() {
                if let Some(job) = job.as_mut() {
                    job.result = Some(match result {
                        Ok(text) => (true, text),
                        Err(e) => (false, e),
                    });
                }
            }
        });
    if let Err(e) = spawned {
        if let Ok(mut job) = JOB.lock() {
            *job = None;
        }
        return Err(format!("can't start: {e}"));
    }
    Ok(())
}

/// `POST /api/v1/adapters/<key>/use`: run the adapter as a software node,
/// first giving it the WinUSB driver if it needs it.
///
/// # Errors
/// Why it can't start (another job is under way).
pub fn start_use(key: &str) -> Result<(), String> {
    let key = key.to_owned();
    start_job(&key.clone(), "use", move || use_adapter(&key))
}

/// `POST /api/v1/adapters/<key>/remove` (`{"give_back": bool}`): stop using
/// it as a node; with `give_back`, then give it Windows' own driver again
/// and remove its node from the window and the cluster.
///
/// # Errors
/// Why it can't start (another job is under way).
pub fn start_remove(shared: &Arc<Shared>, key: &str, body: &Value) -> Result<(), String> {
    let give_back = body["give_back"] == true;
    let key = key.to_owned();
    let shared = shared.clone();
    start_job(&key.clone(), "remove", move || {
        remove_adapter(&shared, &key, give_back)
    })
}

/// `POST /api/v1/adapters/<key>/stop` or `/start`: stop its node but keep it
/// set up, or run it again. The service notices within a few seconds.
///
/// # Errors
/// Why not: no such adapter, or the file can't be written.
pub fn set_running(key_wanted: &str, run: bool) -> Result<(), String> {
    let changed = change_file(|adapters| {
        let adapter = adapters
            .iter_mut()
            .find(|a| key(&a.device) == key_wanted)
            .ok_or("that adapter isn't used as a node")?;
        let changed = adapter.stopped == run;
        adapter.stopped = !run;
        Ok((changed, changed))
    })?;
    if changed {
        info!(
            "adapters: adapter {key_wanted} {}",
            if run { "started" } else { "stopped" }
        );
    }
    Ok(())
}

/// `POST /api/v1/adapters/<key>/restart`: end its program, whatever state
/// its node is in (a stuck one too), and start it again at once.
///
/// # Errors
/// Why not: not used as a node, or stopped.
pub fn restart(key_wanted: &str) -> Result<(), String> {
    let adapter = configured()
        .into_iter()
        .find(|a| key(&a.device) == key_wanted)
        .ok_or("that adapter isn't used as a node")?;
    if adapter.stopped {
        return Err("that node is stopped; start it instead".into());
    }
    RESTARTS.lock().map_err(|_| "busy")?.push(adapter.device);
    info!("adapters: adapter {key_wanted} restarting");
    Ok(())
}

fn find(key_wanted: &str) -> Result<Found, String> {
    found_adapters()?
        .into_iter()
        .find(|f| {
            key(if f.path.is_empty() {
                &f.device_id
            } else {
                &f.path
            }) == key_wanted
        })
        .ok_or_else(|| "that adapter isn't plugged in".to_owned())
}

fn use_adapter(key_wanted: &str) -> Result<String, String> {
    let (Some(software), Some(service)) = (software_dir(), service_dir()) else {
        return Err("can't find the program's folders".into());
    };
    let mut adapter = find(key_wanted)?;
    let mut installed = false;
    if cfg!(windows) && !adapter.is_ready() {
        let work = service.join("winusb-driver").join(key_wanted);
        std::fs::create_dir_all(&work)
            .map_err(|e| format!("can't make {}: {e}", work.display()))?;
        info!("adapters: giving adapter {key_wanted} the WinUSB driver");
        run_helper(&[
            OsStr::new("install"),
            OsStr::new(&adapter.device_id),
            work.as_os_str(),
        ])?;
        installed = true;
        // Windows names the device again under its new driver.
        let device_id = adapter.device_id.clone();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let again = found_adapters()?
                .into_iter()
                .find(|f| f.device_id.eq_ignore_ascii_case(&device_id));
            match again {
                Some(f) if f.is_ready() && !f.path.is_empty() => {
                    adapter = f;
                    break;
                }
                _ if Instant::now() >= deadline => {
                    return Err("the driver was installed, but the adapter didn't come back on it; unplug it and plug it in again, then try once more".into());
                }
                _ => thread::sleep(Duration::from_millis(500)),
            }
        }
    }
    let name = format!("adapter-{}", key(&adapter.path));
    let data = service.join(&name);
    let logs = service.join("logs");
    for dir in [&data, &logs] {
        std::fs::create_dir_all(dir).map_err(|e| format!("can't make {}: {e}", dir.display()))?;
    }
    let added = change_file(|adapters| {
        let used = adapters
            .iter()
            .any(|a| a.device.eq_ignore_ascii_case(&adapter.path));
        if !used {
            adapters.push(Adapter {
                program: software.join(NODE_PROGRAM),
                device: adapter.path.clone(),
                data,
                firmware: software,
                log: Some(logs.join(format!("{name}-node.log"))),
                stopped: false,
            });
        }
        Ok((!used, !used))
    })?;
    if !added {
        return Ok(format!("adapter {key_wanted} is already used"));
    }
    Ok(format!(
        "adapter {key_wanted} is used as a software node{}",
        if installed {
            " (WinUSB driver installed)"
        } else {
            ""
        }
    ))
}

/// Gives every adapter used as a node back to Windows and takes it off the
/// list: run by the uninstaller (`--give-back-adapters`), once the service is
/// gone. What couldn't be given back stays on the list.
pub fn give_all_back() {
    for adapter in configured() {
        let name = key(&adapter.device);
        let given = find(&name)
            .and_then(|a| run_helper(&[OsStr::new(HELPER_GIVE_BACK), OsStr::new(&a.device_id)]))
            .and_then(|_| {
                change_file(|all| {
                    all.retain(|a| key(&a.device) != name);
                    Ok(((), true))
                })
            });
        match given {
            Ok(()) => info!("adapters: adapter {name} has Windows' own driver again"),
            Err(e) => warn!("adapters: adapter {name} wasn't given back: {e}"),
        }
    }
}

fn remove_adapter(shared: &Shared, key_wanted: &str, give_back: bool) -> Result<String, String> {
    let (node, stopped) = change_file(|adapters| {
        let node = adapters
            .iter()
            .find(|a| key(&a.device) == key_wanted)
            .and_then(|a| node_of(&a.device));
        let before = adapters.len();
        adapters.retain(|a| key(&a.device) != key_wanted);
        let stopped = adapters.len() != before;
        Ok(((node, stopped), stopped))
    })?;
    // Linux's driver gets it back either way: there is no driver to remove,
    // and without this it would stay idle until it is plugged in again.
    if !give_back && cfg!(windows) {
        return Ok(format!("adapter {key_wanted} is no longer used"));
    }
    if stopped {
        // Let the service end its program first.
        thread::sleep(PROGRAM_END_WAIT);
    }
    let answer = find(key_wanted)
        .and_then(|a| run_helper(&[OsStr::new(HELPER_GIVE_BACK), OsStr::new(&a.device_id)]));
    if !give_back {
        // Only "stop using it": unplugged or not, that is done.
        if let Err(e) = answer {
            info!("adapters: adapter {key_wanted} wasn't given back to Linux: {e}");
        }
        return Ok(format!("adapter {key_wanted} is no longer used"));
    }
    // Its node is gone for good: off the Nodes page here and in the cluster.
    if let Some(serial) = &node {
        shared.forget_node(serial);
    }
    match answer {
        Ok(_) if cfg!(windows) => Ok(format!(
            "adapter {key_wanted} has Windows' own driver again"
        )),
        Ok(_) => Ok(format!("adapter {key_wanted} is Linux's again")),
        Err(e) => Err(format!(
            "the adapter is no longer used, but its driver wasn't changed: {e}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_short_and_ignore_case() {
        let a = key(r"\\?\usb#vid_2c0a&pid_8761#0001#{a5dcbf10-6530-11d2-901f-00c04fb951ed}");
        let b = key(r"\\?\USB#VID_2C0A&PID_8761#0001#{A5DCBF10-6530-11D2-901F-00C04FB951ED}");
        assert_eq!(a, b);
        assert_eq!(a.len(), 12);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, key("another"));
    }

    #[test]
    fn a_log_set_aside_is_beside_the_log() {
        let log = Path::new("logs").join("adapter-0a1b2c3d4e5f-node.log");
        let old = Path::new("logs").join("adapter-0a1b2c3d4e5f-node.log.old");
        assert_eq!(set_aside(&log), old);
    }

    #[test]
    fn the_service_runs_only_the_installed_node_program() {
        let software = Path::new("installed").join(SOFTWARE_NODE_DIR);
        let adapter = |folder: &str, firmware: &str| Adapter {
            program: Path::new(folder).join("any.exe"),
            device: "usb-1".into(),
            data: "data".into(),
            firmware: firmware.into(),
            log: None,
            stopped: false,
        };
        // From an earlier install folder: the files beside it move along.
        let mut old = adapter("before", "before");
        use_installed(&mut old, &software);
        assert_eq!(old.program, software.join(NODE_PROGRAM));
        assert_eq!(old.firmware, software);
        assert_eq!(old.data, Path::new("data"), "its pairings stay its own");
        // Firmware files kept elsewhere stay the ones used.
        let mut own = adapter("before", "files");
        use_installed(&mut own, &software);
        assert_eq!(own.program, software.join(NODE_PROGRAM));
        assert_eq!(own.firmware, Path::new("files"));
    }
}
