//! The window's Bluetooth adapters page (docs/pc-adapter-plan.md §12): this
//! PC's own supported adapters, which the owner can run as software nodes.
//!
//! Using one: if it isn't on the WinUSB driver yet, `blueteeth-winusb`
//! (beside the node program, firmware/pc/winusb) gives it Windows' WinUSB
//! driver with a driver package signed on this PC; then the adapter is added
//! to the adapters file, which the service watches. Stopping: the adapter
//! leaves the file, and, if asked, gets Windows' own driver back.
//!
//! Only on this PC (lan::local_only): it installs a driver.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::settings;
use crate::tunnel::child::{self, Adapter};

/// The software node's folder in the installed program's folder: the node
/// program, the driver helper and the adapter's firmware files.
pub const SOFTWARE_NODE_DIR: &str = "software-node";
/// The node program.
pub const NODE_PROGRAM: &str = "blueteeth-pc.exe";
/// The driver helper.
pub const DRIVER_HELPER: &str = "blueteeth-winusb.exe";
/// The driver the node needs.
const WINUSB: &str = "WinUSB";
/// How long the service takes to end an adapter's program once it has left
/// the adapters file: noticed within [`WATCH_EVERY`], then up to 10 s.
const PROGRAM_END_WAIT: Duration = Duration::from_secs(15);
/// How often the service reads the adapters file.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);

/// One adapter `blueteeth-winusb list` found.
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

/// The software node's folder, beside the running service.
fn software_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(SOFTWARE_NODE_DIR))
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
    hash.iter().take(6).map(|b| format!("{b:02x}")).collect()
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
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .output()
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
    Ok(run_helper(&[OsStr::new("list")])?
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

fn configured() -> Vec<Adapter> {
    let Some(path) = adapters_path() else {
        return Vec::new();
    };
    child::load(&path).unwrap_or_else(|e| {
        warn!("adapters: {e}");
        Vec::new()
    })
}

/// The page: this PC's supported adapters, plugged in or listed in the
/// adapters file, and the job under way or last finished.
#[must_use]
pub fn page_json() -> Value {
    if !cfg!(windows) {
        return json!({ "supported": false, "why": "Only on Windows for now." });
    }
    let found = match found_adapters() {
        Ok(found) => found,
        Err(e) => return json!({ "supported": false, "why": e }),
    };
    let listed = configured();
    let is_listed =
        |path: &str| !path.is_empty() && listed.iter().any(|a| a.device.eq_ignore_ascii_case(path));
    let mut adapters: Vec<Value> = found
        .iter()
        .map(|f| {
            json!({
                "key": key(if f.path.is_empty() { &f.device_id } else { &f.path }),
                "description": f.description,
                "winusb": f.driver.eq_ignore_ascii_case(WINUSB),
                "driver": f.driver,
                "used": is_listed(&f.path),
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
                "winusb": true,
                "driver": "",
                "used": true,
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
    json!({ "supported": true, "adapters": adapters, "job": job })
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

/// `POST /api/v1/adapters/<key>/stop` (`{"give_back": bool}`): stop running
/// it; with `give_back`, then give it Windows' own driver again.
///
/// # Errors
/// Why it can't start (another job is under way).
pub fn start_stop(key: &str, body: &Value) -> Result<(), String> {
    let give_back = body["give_back"] == true;
    let key = key.to_owned();
    start_job(&key.clone(), "stop", move || stop_adapter(&key, give_back))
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
    let (Some(software), Some(service), Some(file)) =
        (software_dir(), service_dir(), adapters_path())
    else {
        return Err("can't find the program's folders".into());
    };
    let mut adapter = find(key_wanted)?;
    let mut installed = false;
    if !adapter.driver.eq_ignore_ascii_case(WINUSB) {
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
                Some(f) if f.driver.eq_ignore_ascii_case(WINUSB) && !f.path.is_empty() => {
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
    let mut adapters = configured();
    if adapters
        .iter()
        .any(|a| a.device.eq_ignore_ascii_case(&adapter.path))
    {
        return Ok(format!("adapter {key_wanted} is already used"));
    }
    let name = format!("adapter-{}", key(&adapter.path));
    let data = service.join(&name);
    let logs = service.join("logs");
    for dir in [&data, &logs] {
        std::fs::create_dir_all(dir).map_err(|e| format!("can't make {}: {e}", dir.display()))?;
    }
    adapters.push(Adapter {
        program: software.join(NODE_PROGRAM),
        device: adapter.path.clone(),
        data,
        firmware: software,
        log: Some(logs.join(format!("{name}-node.log"))),
    });
    child::save(&file, &adapters).map_err(|e| e.to_string())?;
    Ok(format!(
        "adapter {key_wanted} is used as a software node{}",
        if installed {
            " (WinUSB driver installed)"
        } else {
            ""
        }
    ))
}

fn stop_adapter(key_wanted: &str, give_back: bool) -> Result<String, String> {
    let file = adapters_path().ok_or("can't find the program's folders")?;
    let mut adapters = configured();
    let before = adapters.len();
    adapters.retain(|a| key(&a.device) != key_wanted);
    let stopped = adapters.len() != before;
    if stopped {
        child::save(&file, &adapters).map_err(|e| e.to_string())?;
    }
    if !give_back {
        return Ok(format!("adapter {key_wanted} is no longer used"));
    }
    if stopped {
        // Let the service end its program first.
        thread::sleep(PROGRAM_END_WAIT);
    }
    let adapter = find(key_wanted)?;
    let answer = run_helper(&[OsStr::new("uninstall"), OsStr::new(&adapter.device_id)]);
    match answer {
        Ok(_) => Ok(format!(
            "adapter {key_wanted} has Windows' own driver again"
        )),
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
}
