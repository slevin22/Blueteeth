//! Running as a Windows service (docs/packaging.md): the installer
//! registers `blueteeth-service.exe --service` with Windows' service
//! manager as **Blueteeth**, started at boot as LocalSystem, so nodes and
//! devices work before anyone signs in.
//!
//! - [`run`] hands the service's body to the service manager (with
//!   `--service`); a stop or shutdown sets [`stopping`], which the body's
//!   main loop checks, and the service then reports itself stopped.
//! - [`install`] (`--install-service`, from the installer, elevated)
//!   creates or updates the service: automatic start (an existing one keeps
//!   its start type), restarted by Windows if it fails, and startable and stoppable by anyone signed in on this
//!   PC (the tray's Start, Stop and Restart); then starts it, unless asked
//!   to leave it stopped or it's disabled.
//! - [`uninstall`] (`--uninstall-service`) stops and removes it.
//!
//! Without `--service` the program runs as before (a development run, or
//! Linux): [`stopping`] is never set and [`as_service`] is false.
//!
//! No `unsafe`: the entry function Windows calls ignores the arguments it
//! is given (they'd need raw pointers read), and the service manager's
//! security descriptor is set by `sc.exe`.

// =============================================================================
// Imports
// =============================================================================

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

// =============================================================================
// Constants
// =============================================================================

/// The service's name in Windows' service manager.
pub const NAME: &str = "Blueteeth";

/// Who may do what with the service (`sc sdset`): Windows' default for a
/// service, plus start, stop and query for anyone signed in on this PC
/// (interactive users), as the window is theirs too (owner, 2026-12-17).
pub const SERVICE_SDDL: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)\
(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)\
(A;;CCLCSWRPWPDTLOCRRC;;;IU)\
(A;;CCLCSWLOCRRC;;;SU)";

// =============================================================================
// State
// =============================================================================

static AS_SERVICE: AtomicBool = AtomicBool::new(false);
static STOPPING: AtomicBool = AtomicBool::new(false);
/// Ends [`pause`] when `STOPPING` turns true.
static PAUSE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Whether this process runs as the Windows service (`--service`).
#[must_use]
pub fn as_service() -> bool {
    AS_SERVICE.load(Ordering::Relaxed)
}

/// Whether Windows asked the service to stop (it's stopping or the PC is
/// shutting down): the main loop returns.
#[must_use]
pub fn stopping() -> bool {
    STOPPING.load(Ordering::Relaxed)
}

/// Waits `time`, or until Windows asks the service to stop: it may end the
/// process a few seconds later, as it shuts down.
pub fn pause(time: Duration) {
    let (lock, asked) = &PAUSE;
    let held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    drop(asked.wait_timeout_while(held, time, |()| !stopping()));
}

/// Notes that the service is to stop.
#[cfg(any(windows, test))]
fn ask_to_stop() {
    let (lock, asked) = &PAUSE;
    let held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    STOPPING.store(true, Ordering::Relaxed);
    drop(held);
    asked.notify_all();
}

/// Marks this process as the service, before anything reads a path that
/// depends on it (the window token's folder).
pub fn mark_as_service() {
    AS_SERVICE.store(true, Ordering::Relaxed);
}

// =============================================================================
// Windows
// =============================================================================

#[cfg(windows)]
mod imp {
    use std::ffi::OsString;
    use std::path::Path;
    use std::process::Command;
    use std::sync::{Mutex, OnceLock, PoisonError};
    use std::time::Duration;

    use log::{error, info, warn};
    use windows_service::service::{
        ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
        ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod,
        ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
    };
    use windows_service::service_control_handler::{
        self, ServiceControlHandlerResult, ServiceStatusHandle,
    };
    use windows_service::service_dispatcher;
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

    use super::{NAME, SERVICE_SDDL};

    /// The service's body, as [`run`] was given it.
    type Body = Box<dyn Fn() -> Result<(), String> + Send + Sync>;
    static BODY: OnceLock<Body> = OnceLock::new();

    /// Where the state is told while the service runs; none once it ends, so
    /// that a late stop can't say "stopping" after "stopped".
    static RUNNING: Mutex<Option<ServiceStatusHandle>> = Mutex::new(None);

    pub fn run(body: Body) -> Result<(), String> {
        super::mark_as_service();
        if BODY.set(body).is_err() {
            return Err("the service was started twice".to_owned());
        }
        service_dispatcher::start(NAME, entry).map_err(|e| {
            format!(
                "can't start as a Windows service ({e}); without --service it runs as a program"
            )
        })
    }

    /// What Windows calls on the service's own thread. The arguments are
    /// left alone: nothing is passed in them, and reading them needs
    /// raw pointers.
    extern "system" fn entry(_count: u32, _arguments: *mut *mut u16) {
        if let Err(e) = service_main() {
            error!("Windows service: {e}");
        }
    }

    /// `step` rises while the service is stopping, and is 0 otherwise.
    fn status(state: ServiceState, exit: u32, step: u32) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: if exit == 0 {
                ServiceExitCode::Win32(0)
            } else {
                ServiceExitCode::ServiceSpecific(exit)
            },
            checkpoint: step,
            wait_hint: Duration::from_secs(10),
            process_id: None,
        }
    }

    fn service_main() -> Result<(), String> {
        let handle = service_control_handler::register(NAME, |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                info!("Windows asked the service to stop");
                super::ask_to_stop();
                let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(handle) = running.as_ref() {
                    let _ = handle.set_service_status(status(ServiceState::StopPending, 0, 1));
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })
        .map_err(|e| format!("can't take service controls: {e}"))?;
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
        handle
            .set_service_status(status(ServiceState::Running, 0, 0))
            .map_err(|e| format!("can't say it's running: {e}"))?;
        let result = BODY.get().map_or(Ok(()), |body| body());
        let exit = match &result {
            Ok(()) => 0,
            Err(e) => {
                error!("the service stopped: {e}");
                1
            }
        };
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let _ = handle.set_service_status(status(ServiceState::StopPending, exit, 2));
        let _ = handle.set_service_status(status(ServiceState::Stopped, exit, 0));
        // Threads (USB/IP, nodes, the window) end with the process.
        std::process::exit(i32::from(exit != 0));
    }

    pub fn install(exe: &Path, start: bool) -> Result<(), String> {
        let manager = ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
        )
        .map_err(|e| format!("can't open the service manager (run elevated): {e}"))?;
        let mut info = ServiceInfo {
            name: OsString::from(NAME),
            display_name: OsString::from("Blueteeth"),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: exe.to_path_buf(),
            launch_arguments: vec![OsString::from("--service")],
            dependencies: Vec::new(),
            account_name: None, // LocalSystem
            account_password: None,
        };
        let access = ServiceAccess::QUERY_STATUS
            | ServiceAccess::QUERY_CONFIG
            | ServiceAccess::CHANGE_CONFIG
            | ServiceAccess::START
            | ServiceAccess::STOP;
        let service = match manager.open_service(NAME, access) {
            Ok(service) => {
                if let Ok(now) = service.query_config() {
                    info.start_type = now.start_type;
                }
                service
                    .change_config(&info)
                    .map_err(|e| format!("can't update the service: {e}"))?;
                info!("updated the Blueteeth service");
                service
            }
            Err(_) => {
                let service = manager
                    .create_service(&info, access)
                    .map_err(|e| format!("can't create the service: {e}"))?;
                info!("created the Blueteeth service");
                service
            }
        };
        service
            .set_description("Relays Bluetooth controllers from Blueteeth nodes to this PC.")
            .map_err(|e| format!("can't describe the service: {e}"))?;
        let restart = |secs| ServiceAction {
            action_type: ServiceActionType::Restart,
            delay: Duration::from_secs(secs),
        };
        service
            .update_failure_actions(ServiceFailureActions {
                reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86_400)),
                reboot_msg: None,
                command: None,
                actions: Some(vec![restart(5), restart(10), restart(60)]),
            })
            .map_err(|e| format!("can't set the service's restarts: {e}"))?;
        service
            .set_failure_actions_on_non_crash_failures(true)
            .map_err(|e| format!("can't set the service's restarts: {e}"))?;
        let sdset = Command::new(crate::wake::system32("sc.exe"))
            .args(["sdset", NAME, SERVICE_SDDL])
            .output()
            .map_err(|e| format!("can't run sc.exe: {e}"))?;
        if !sdset.status.success() {
            return Err(format!(
                "can't let signed-in users start and stop the service: {}",
                String::from_utf8_lossy(&sdset.stdout).trim()
            ));
        }
        match service.query_status() {
            Ok(s) if s.current_state == ServiceState::Running => {}
            _ if !start || info.start_type == ServiceStartType::Disabled => {
                info!("the Blueteeth service is left stopped");
            }
            _ => service
                .start::<&str>(&[])
                .map_err(|e| format!("can't start the service: {e}"))?,
        }
        Ok(())
    }

    pub fn uninstall() -> Result<(), String> {
        let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
            .map_err(|e| format!("can't open the service manager (run elevated): {e}"))?;
        let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
        let Ok(service) = manager.open_service(NAME, access) else {
            return Ok(()); // not installed
        };
        if service
            .query_status()
            .is_ok_and(|s| s.current_state != ServiceState::Stopped)
        {
            if let Err(e) = service.stop() {
                warn!("can't stop the service: {e}");
            }
            for _ in 0..40 {
                if service
                    .query_status()
                    .is_ok_and(|s| s.current_state == ServiceState::Stopped)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        service
            .delete()
            .map_err(|e| format!("can't remove the service: {e}"))
    }
}

// =============================================================================
// Public API
// =============================================================================

/// Runs `body` as the Windows service; returns when it has stopped (in
/// practice the process exits then). `body` should return soon after
/// [`stopping`] turns true.
///
/// # Errors
/// If this process wasn't started by the service manager, or outside
/// Windows.
pub fn run(body: Box<dyn Fn() -> Result<(), String> + Send + Sync>) -> Result<(), String> {
    #[cfg(windows)]
    {
        imp::run(body)
    }
    #[cfg(not(windows))]
    {
        let _ = body;
        Err("--service is for Windows; systemd runs the service elsewhere".to_owned())
    }
}

/// Creates or updates the service for `exe` and, with `start`, starts it
/// (elevated).
///
/// # Errors
/// Why it couldn't (not elevated, or outside Windows).
pub fn install(exe: &std::path::Path, start: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        imp::install(exe, start)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, start);
        Err("--install-service is for Windows".to_owned())
    }
}

/// Stops and removes the service, if it's there (elevated).
///
/// # Errors
/// Why it couldn't (not elevated, or outside Windows).
pub fn uninstall() -> Result<(), String> {
    #[cfg(windows)]
    {
        imp::uninstall()
    }
    #[cfg(not(windows))]
    {
        Err("--uninstall-service is for Windows".to_owned())
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_in_users_may_start_stop_and_query_the_service() {
        let iu = SERVICE_SDDL
            .split(')')
            .find(|ace| ace.ends_with(";;;IU"))
            .unwrap_or_default();
        for right in ["RP", "WP", "LO"] {
            assert!(iu.contains(right), "{right} in {iu}");
        }
        // Not the rights to change or delete it.
        for right in ["DC", "SD", "WD", "WO"] {
            assert!(!iu.contains(right), "{right} in {iu}");
        }
    }

    #[test]
    fn a_pause_ends_when_the_service_is_asked_to_stop() {
        assert!(!stopping(), "not before anybody asks");
        let started = std::time::Instant::now();
        pause(Duration::from_millis(50));
        assert!(started.elapsed() >= Duration::from_millis(50));
        let asking = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            ask_to_stop();
        });
        pause(Duration::from_secs(60));
        assert!(stopping());
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(asking.join().is_ok());
    }
}
