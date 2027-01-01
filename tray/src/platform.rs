//! The few operating-system calls the tray makes, behind `cfg` (standards
//! §2.3). They run the system's own programs rather than calling it
//! directly, so no unsafe code is needed here (`blueteeth-platform` has what
//! no program does).
//!
//! - Windows: notifications are toasts shown by Windows PowerShell (part of
//!   Windows), which reaches the toast API with no extra crate; start at
//!   sign-in is this user's `Run` key; the app window is Edge's `--app`.
//! - Linux (docs/packaging.md): notifications through `notify-send`; start
//!   at sign-in is an XDG autostart entry (the package's one in
//!   `/etc/xdg/autostart`, overridden per user in `~/.config/autostart`);
//!   the app window is a Chromium-family browser's `--app` when one is
//!   installed, otherwise `xdg-open`; one tray per session holds a socket
//!   name ([`claim_tray`]).

// =============================================================================
// Imports
// =============================================================================

use std::ffi::{OsStr, OsString};
use std::io;
#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt;
#[cfg(target_os = "linux")]
use std::os::unix::net::{SocketAddr, UnixListener};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(target_os = "windows")]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

// =============================================================================
// Constants
// =============================================================================

/// Where Windows keeps the programs started at sign-in, for this user only.
#[cfg(target_os = "windows")]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// The tray's entry under [`RUN_KEY`].
#[cfg(target_os = "windows")]
const RUN_VALUE: &str = "Blueteeth tray";

/// The tray's entry under [`RUN_KEY`] before the rename to Blueteeth
/// (docs/rename.md): moved to [`RUN_VALUE`], and removed whenever that is
/// written or removed.
#[cfg(target_os = "windows")]
const OLD_RUN_VALUES: [&str; 2] = ["Roam BT tray", "Roamba tray"];

/// The name notifications are shown under. Windows shows toasts only for a
/// known app ID; an unpackaged program makes one known by naming it here,
/// for this user only.
#[cfg(target_os = "windows")]
const APP_ID: &str = "Blueteeth.Tray";

/// How the title of an open Blueteeth window starts (the page's
/// `document.title`).
#[cfg(target_os = "windows")]
const WINDOW_TITLE: &str = "Blueteeth: ";

/// Asks a question above the other windows; the title and text come in the
/// environment, never as script text.
#[cfg(target_os = "windows")]
const ASK_SCRIPT: &str = r"
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.Application]::EnableVisualStyles()
$top = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }
$said = [System.Windows.Forms.MessageBox]::Show($top, $env:BLUETEETH_ASK_TEXT, $env:BLUETEETH_ASK_TITLE, 'YesNo', 'Question')
if ($said -eq 'Yes') { exit 10 } else { exit 11 }
";

/// [`ASK_SCRIPT`]'s answers: exit codes PowerShell has no use for itself.
#[cfg(target_os = "windows")]
const ASKED_YES: i32 = 10;
#[cfg(target_os = "windows")]
const ASKED_NO: i32 = 11;

/// Asks in a small window at the bottom right, above the other windows, that
/// never takes the keyboard (a game in full screen keeps going), and closes
/// by itself when its time is up. Everything it says comes in the
/// environment, never as script text.
#[cfg(target_os = "windows")]
const OFFER_SCRIPT: &str = r"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationFramework
$global:said = 12
$global:left = [int]$env:BLUETEETH_ASK_SECONDS
$w = New-Object System.Windows.Window -Property @{ Title = $env:BLUETEETH_ASK_TITLE; Topmost = $true; ShowActivated = $false; Width = 380; SizeToContent = 'Height'; ResizeMode = 'NoResize'; WindowStartupLocation = 'Manual'; Left = -9999 }
$all = New-Object System.Windows.Controls.StackPanel -Property @{ Margin = '16' }
$text = New-Object System.Windows.Controls.TextBlock -Property @{ Text = $env:BLUETEETH_ASK_TEXT; TextWrapping = 'Wrap'; FontSize = 14 }
$count = New-Object System.Windows.Controls.TextBlock -Property @{ TextWrapping = 'Wrap'; Margin = '0,8,0,0'; Opacity = 0.7 }
$row = New-Object System.Windows.Controls.StackPanel -Property @{ Orientation = 'Horizontal'; HorizontalAlignment = 'Right'; Margin = '0,14,0,0' }
$yes = New-Object System.Windows.Controls.Button -Property @{ Content = (New-Object System.Windows.Controls.TextBlock -Property @{ Text = $env:BLUETEETH_ASK_YES }); Padding = '14,5'; Margin = '0,0,8,0' }
$no = New-Object System.Windows.Controls.Button -Property @{ Content = (New-Object System.Windows.Controls.TextBlock -Property @{ Text = $env:BLUETEETH_ASK_NO }); Padding = '14,5' }
$yes.Add_Click({ $global:said = 10; $w.Close() })
$no.Add_Click({ $global:said = 11; $w.Close() })
[void]$row.Children.Add($yes); [void]$row.Children.Add($no)
[void]$all.Children.Add($text); [void]$all.Children.Add($count); [void]$all.Children.Add($row)
$w.Content = $all
$say = { $count.Text = $env:BLUETEETH_ASK_AFTER.Replace('{s}', [string]$global:left) }
& $say
$w.Add_ContentRendered({ $a = [System.Windows.SystemParameters]::WorkArea; $w.Left = $a.Right - $w.ActualWidth - 16; $w.Top = [Math]::Max($a.Top, $a.Bottom - $w.ActualHeight - 16 - 200 * [int]$env:BLUETEETH_ASK_PLACE) })
$t = New-Object System.Windows.Threading.DispatcherTimer -Property @{ Interval = [TimeSpan]::FromSeconds(1) }
$t.Add_Tick({ $global:left--; if ($global:left -le 0) { $w.Close() } else { & $say } })
$t.Start()
[void]$w.ShowDialog()
exit $global:said
";

/// [`OFFER_SCRIPT`]'s answer when its time was up.
#[cfg(target_os = "windows")]
const ASKED_TIME_UP: i32 = 12;

/// Where [`APP_ID`] is described to Windows.
#[cfg(target_os = "windows")]
const APP_ID_KEY: &str = r"HKCU\Software\Classes\AppUserModelId\Blueteeth.Tray";

/// The app ID's key from before the rename (docs/rename.md), removed at
/// start by [`remove_old_app_id`].
#[cfg(target_os = "windows")]
const OLD_APP_ID_KEYS: [&str; 2] = [
    r"HKCU\Software\Classes\AppUserModelId\RoamBT.Tray",
    r"HKCU\Software\Classes\AppUserModelId\Roamba.Tray",
];

/// Starts a console program without a console window flashing up.
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How many questions are open, and whether they're to close: the tray ends.
static OPEN: AtomicUsize = AtomicUsize::new(0);
static ENDING: AtomicBool = AtomicBool::new(false);

/// How long the tray waits for its questions to close as it ends.
const CLOSING: std::time::Duration = std::time::Duration::from_secs(2);

/// How often an open question is looked at.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(200);

/// The XDG autostart entry's file name, the same in the package's system
/// folder and the user's.
pub const AUTOSTART_FILE: &str = "blueteeth-tray.desktop";

/// Where the package puts the autostart entry for every user.
pub const SYSTEM_AUTOSTART_DIR: &str = "/etc/xdg/autostart";

/// Browsers that open an app-style window with `--app=<url>`, in the order
/// tried (Linux).
pub const APP_BROWSERS: [&str; 7] = [
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "microsoft-edge",
    "microsoft-edge-stable",
    "brave-browser",
];

/// Shows one toast whose two lines come from the environment, so nothing
/// the service sent is ever part of the script itself. `{APP_ID}` is
/// replaced before use.
#[cfg(target_os = "windows")]
const TOAST_SCRIPT: &str = "$ErrorActionPreference = 'Stop'; \
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]; \
$xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$lines = $xml.GetElementsByTagName('text'); \
[void]$lines.Item(0).AppendChild($xml.CreateTextNode($env:BLUETEETH_TOAST_TITLE)); \
[void]$lines.Item(1).AppendChild($xml.CreateTextNode($env:BLUETEETH_TOAST_BODY)); \
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml); \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{APP_ID}').Show($toast)";

// =============================================================================
// Types
// =============================================================================

/// A question that closes by itself ([`offer`]).
#[derive(Debug, Clone)]
pub struct Offer<'a> {
    /// The window's title.
    pub title: &'a str,
    /// What it says.
    pub text: &'a str,
    /// The first button.
    pub yes: &'a str,
    /// The second button.
    pub no: &'a str,
    /// What happens without an answer; `{s}` stands for the seconds left.
    pub after: &'a str,
    /// How long it stays, in seconds.
    pub seconds: u32,
    /// Whether it may be a dialog, which can take the keyboard, where a
    /// notification can't have buttons (Linux): only just after a click in
    /// the tray's menu.
    pub dialog: bool,
}

/// Counts an open [`Offer`], for [`end_offers`].
struct Open;

impl Open {
    fn new() -> Self {
        OPEN.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A question's place on the screen, counted from the bottom, so that two at
/// once don't cover each other.
#[cfg(target_os = "windows")]
struct Place(usize);

#[cfg(target_os = "windows")]
static PLACES: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];

#[cfg(target_os = "windows")]
impl Place {
    /// The lowest one free; with all taken, above them.
    fn take() -> Self {
        let free = PLACES.iter().position(|p| !p.swap(true, Ordering::AcqRel));
        Self(free.unwrap_or(PLACES.len()))
    }
}

#[cfg(target_os = "windows")]
impl Drop for Place {
    fn drop(&mut self) {
        if let Some(place) = PLACES.get(self.0) {
            place.store(false, Ordering::Release);
        }
    }
}

/// How an [`Offer`] was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// The first button.
    Yes,
    /// The second button.
    No,
    /// Nothing, until its time was up or it was closed.
    Nothing,
}

/// The right to show the tray icon, for as long as it's kept.
#[derive(Debug)]
pub struct TrayClaim {
    #[cfg(target_os = "linux")]
    _name: Option<UnixListener>,
    /// Open to nobody else while this tray runs.
    #[cfg(target_os = "windows")]
    _file: Option<std::fs::File>,
}

// =============================================================================
// Public API
// =============================================================================

/// Whether this run shows the tray icon; `opening` when it was started to
/// open the window (`--open`). On Windows that run only opens the window.
/// Not if this session has an icon already.
/// On Linux the app menu has no other way to bring the icon back after
/// "Quit" or a first install, so it shows the icon too, unless this session
/// has one already.
#[cfg(target_os = "windows")]
#[must_use]
pub fn claim_tray(opening: bool) -> Option<TrayClaim> {
    if opening {
        return None;
    }
    // One per sign-in: somebody may be signed in twice, by Remote Desktop.
    let session: String = std::env::var("SESSIONNAME")
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let name = format!("blueteeth-tray-{session}.lock");
    claim_file(&std::env::temp_dir().join(name))
}

/// Holds the file at `path` open to nobody else: free again the moment the
/// program ends, however it ends. `None` if another program holds it.
#[cfg(target_os = "windows")]
fn claim_file(path: &Path) -> Option<TrayClaim> {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARING_VIOLATION: i32 = 32;
    let opened = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path);
    match opened {
        Ok(file) => Some(TrayClaim { _file: Some(file) }),
        Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) => None,
        Err(e) => {
            log::warn!("can't tell whether a tray icon is already shown: {e}");
            Some(TrayClaim { _file: None })
        }
    }
}

/// See the Windows version.
#[cfg(target_os = "linux")]
#[must_use]
pub fn claim_tray(_opening: bool) -> Option<TrayClaim> {
    // The runtime folder is one per signed-in user.
    let session = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    claim_name(&format!("blueteeth-tray{session}"))
}

/// Holds `name` in Linux's abstract socket space: free again the moment the
/// program ends, however it ends. `None` if another program holds it.
#[cfg(target_os = "linux")]
fn claim_name(name: &str) -> Option<TrayClaim> {
    let bound = SocketAddr::from_abstract_name(name).and_then(|a| UnixListener::bind_addr(&a));
    match bound {
        Ok(listener) => Some(TrayClaim {
            _name: Some(listener),
        }),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => None,
        Err(e) => {
            log::warn!("can't tell whether a tray icon is already shown: {e}");
            Some(TrayClaim { _name: None })
        }
    }
}

/// Where Microsoft Edge may be, given the `ProgramFiles(x86)` and
/// `ProgramFiles` folders, in the order to try them.
#[must_use]
pub fn edge_candidates(
    program_files_x86: Option<&str>,
    program_files: Option<&str>,
) -> Vec<PathBuf> {
    [program_files_x86, program_files]
        .into_iter()
        .flatten()
        .filter(|dir| !dir.is_empty())
        .map(|dir| {
            PathBuf::from(dir)
                .join("Microsoft")
                .join("Edge")
                .join("Application")
                .join("msedge.exe")
        })
        .collect()
}

/// Opens a web address in an app-style window (Edge with `--app`) when
/// Edge is installed, otherwise in the default browser.
///
/// The window's address carries its token after the `#`
/// ([`crate::client::page_address`]), so it is on this browser process's
/// command line, which this user's other programs (and administrators) can
/// read; no other way to hand Edge an address exists. The page takes it out
/// of the address at once, and the service makes a new token each start.
///
/// # Errors
///
/// If neither could be started.
pub fn open_app_window(url: &str) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let x86 = std::env::var("ProgramFiles(x86)").ok();
        let native = std::env::var("ProgramFiles").ok();
        let edge = edge_candidates(x86.as_deref(), native.as_deref())
            .into_iter()
            .find(|path| path.is_file());
        if let Some(edge) = edge {
            if launch(Command::new(edge).arg(format!("--app={url}"))).is_ok() {
                return Ok(());
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let browser = APP_BROWSERS
            .iter()
            .find_map(|name| find_on_path(name, &path));
        if let Some(browser) = browser {
            let started = launch(
                Command::new(browser)
                    .arg(format!("--app={url}"))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            );
            if started.is_ok() {
                return Ok(());
            }
        }
    }
    open_url(url)
}

/// Brings the Blueteeth window that is already open to the front, if there
/// is one, and says whether it was there already. Windows only: elsewhere the
/// browser decides.
#[must_use]
pub fn show_open_window() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        blueteeth_platform::window::bring_forward(WINDOW_TITLE)
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// The installed service beside the tray program `tray_exe`
/// (`blueteeth-service.exe` in the same folder, as the installer lays them
/// out).
#[must_use]
pub fn service_beside(tray_exe: &Path) -> PathBuf {
    tray_exe.with_file_name(if cfg!(target_os = "windows") {
        "blueteeth-service.exe"
    } else {
        "blueteeth-service"
    })
}

/// Starts the service installed beside the tray ([`service_beside`]), with
/// no console window, and leaves it running. `Ok(false)` if there's none
/// there (a development build) or outside Windows, where systemd starts it.
///
/// # Errors
///
/// If it is there but couldn't be started.
pub fn start_service() -> io::Result<bool> {
    #[cfg(target_os = "windows")]
    {
        let service = service_beside(&std::env::current_exe()?);
        if !service.is_file() {
            return Ok(false);
        }
        let mut command = Command::new(&service);
        if let Some(dir) = service.parent() {
            command.current_dir(dir);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| true)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(false)
    }
}

/// Starts the tray at `exe` with `args`, to take over from this one, and
/// leaves it running.
///
/// # Errors
///
/// If it can't be started.
pub fn start_renewed_tray(exe: &Path, args: &[String]) -> io::Result<()> {
    Command::new(exe)
        .args(args)
        .env(crate::renewal::RENEWED_VAR, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Gives up the right to show the tray icon, for the tray that takes over.
pub fn give_up(claim: Option<TrayClaim>) {
    drop(claim);
}

/// The Windows service's name (the installer registers it; see the
/// service's `winservice` module).
pub const SERVICE_NAME: &str = "Blueteeth";

/// What the tray's Service menu asks of the Windows service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceOp {
    /// Start it.
    Start,
    /// Stop it.
    Stop,
    /// Stop it, wait until it has, and start it again.
    Restart,
}

/// The state number in `sc.exe query` output (`STATE : 4  RUNNING`): 1
/// stopped, 2 starting, 3 stopping, 4 running.
#[must_use]
pub fn parse_sc_state(text: &str) -> Option<u32> {
    text.lines()
        .find(|line| line.trim_start().starts_with("STATE"))?
        .split(':')
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Runs `reg.exe` with no console window, and says how it ended.
#[cfg(target_os = "windows")]
fn reg(args: &[&str]) -> io::Result<std::process::ExitStatus> {
    Command::new("reg.exe")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
}

/// Starts a program and leaves it running. A thread waits for it to end:
/// on Linux an ended program that no one waited for stays in the process
/// table for as long as the tray runs.
fn launch(command: &mut Command) -> io::Result<()> {
    let mut child = command.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(target_os = "windows")]
fn sc(args: &[&str]) -> io::Result<std::process::Output> {
    Command::new("sc.exe")
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

/// Whether the Windows service is installed (the installer's; a
/// development build runs without one). False elsewhere.
#[must_use]
pub fn service_installed() -> bool {
    #[cfg(target_os = "windows")]
    {
        sc(&["query", SERVICE_NAME]).is_ok_and(|o| o.status.success())
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Does `op` to the Windows service and waits (up to 30 s) until it's
/// done. Anyone signed in may (the installer allows it).
///
/// # Errors
/// What `sc.exe` said, or that the service didn't stop or start in time.
pub fn control_service(op: ServiceOp) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let state = || {
            sc(&["query", SERVICE_NAME])
                .ok()
                .and_then(|o| parse_sc_state(&String::from_utf8_lossy(&o.stdout)))
        };
        let wait_for = |wanted: u32| {
            for _ in 0..120 {
                if state() == Some(wanted) {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Err(io::Error::other("the service didn't change in time"))
        };
        let run = |verb: &str, already: u32| {
            let output = sc(&[verb, SERVICE_NAME])?;
            if output.status.success() || state() == Some(already) {
                Ok(())
            } else {
                Err(io::Error::other(
                    String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .map(str::trim)
                        .rfind(|l| !l.is_empty())
                        .unwrap_or("sc.exe failed")
                        .to_owned(),
                ))
            }
        };
        match op {
            ServiceOp::Start => {
                run("start", 4)?;
                wait_for(4)
            }
            ServiceOp::Stop => {
                run("stop", 1)?;
                wait_for(1)
            }
            ServiceOp::Restart => {
                if state() != Some(1) {
                    run("stop", 1)?;
                    wait_for(1)?;
                }
                run("start", 4)?;
                wait_for(4)
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = op;
        Err(io::Error::other(
            "the tray controls the Windows service only",
        ))
    }
}

/// The first `name` in the folders of a `PATH` value that is a file.
#[must_use]
pub fn find_on_path(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// The folder the service keeps its window token in and the tray its
/// first-run file: `%LOCALAPPDATA%\Blueteeth` on Windows,
/// `~/.local/share/blueteeth` elsewhere (as the service); the old folder from
/// before the rename while it hasn't moved yet ([`crate::rename`]). `None`
/// without that variable.
#[must_use]
pub fn data_dir() -> Option<PathBuf> {
    Some(crate::rename::pick_data_dir(&data_base()?))
}

/// The folder [`data_dir`] is in: `%LOCALAPPDATA%` on Windows,
/// `~/.local/share` elsewhere.
#[must_use]
pub fn data_base() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(base))
    } else {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(home).join(".local").join("share"))
    }
}

/// This user's autostart folder: `$XDG_CONFIG_HOME/autostart` (when it is
/// an absolute path, as the spec asks), else `~/.config/autostart`.
#[must_use]
pub fn user_autostart_dir(
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(config) = xdg_config_home.filter(|v| Path::new(v).is_absolute()) {
        return Some(PathBuf::from(config).join("autostart"));
    }
    let home = home.filter(|v| !v.is_empty())?;
    Some(PathBuf::from(home).join(".config").join("autostart"))
}

/// Where a program running from `exe` is installed. Linux adds
/// " (deleted)" to a running program's path once an upgrade has put a new
/// file in its place; the path without it is that new file's.
#[must_use]
pub fn installed_path(exe: PathBuf) -> PathBuf {
    match exe
        .to_str()
        .and_then(|path| path.strip_suffix(" (deleted)"))
    {
        Some(path) if !exe.exists() => PathBuf::from(path),
        _ => exe,
    }
}

/// The tray's XDG autostart entry: starts `exe` at sign-in, or (`enabled`
/// false) hides the package's entry for this user.
#[must_use]
pub fn autostart_entry(exe: &Path, enabled: bool) -> String {
    let quoted = exe
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let mut text = format!(
        "[Desktop Entry]\nType=Application\nName=Blueteeth tray\n\
         Comment=Blueteeth status in the notification area\nExec=\"{quoted}\"\n\
         Icon=blueteeth\nTerminal=false\nNoDisplay=true\n\
         X-GNOME-Autostart-enabled={enabled}\n"
    );
    if !enabled {
        text.push_str("Hidden=true\n");
    }
    text
}

/// Whether an autostart entry's text starts the program: not `Hidden`, and
/// not turned off for GNOME.
#[must_use]
pub fn autostart_entry_enabled(text: &str) -> bool {
    !text.lines().map(str::trim).any(|line| {
        line.eq_ignore_ascii_case("Hidden=true")
            || line.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

/// Whether the tray starts at sign-in by XDG autostart, given the text of
/// this user's entry and the package's: the user's decides when there is
/// one.
#[must_use]
pub fn xdg_autostart_enabled(user: Option<&str>, system: Option<&str>) -> bool {
    match (user, system) {
        (Some(user), _) => autostart_entry_enabled(user),
        (None, Some(system)) => autostart_entry_enabled(system),
        (None, None) => false,
    }
}

/// Opens a web address in the default browser.
///
/// # Errors
///
/// If the browser couldn't be started.
pub fn open_url(url: &str) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer.exe");
    #[cfg(not(target_os = "windows"))]
    let mut command = Command::new("xdg-open");
    // explorer.exe returns an error code even when it worked, so only a
    // failure to start counts.
    launch(command.arg(url))
}

/// Opens a folder in the file manager.
///
/// # Errors
///
/// If it isn't a folder (a file would be run), or the file manager couldn't
/// be started.
pub fn open_folder(folder: &Path) -> io::Result<()> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(io::Error::other("not a folder"));
    }
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer.exe");
    #[cfg(not(target_os = "windows"))]
    let mut command = Command::new("xdg-open");
    launch(command.arg(folder))
}

/// Removes the notification app ID the tray had before the rename, if this
/// user has it. Returns whether there was one.
#[must_use]
pub fn remove_old_app_id() -> bool {
    #[cfg(target_os = "windows")]
    {
        let mut any = false;
        for key in OLD_APP_ID_KEYS {
            any |= reg(&["delete", key, "/f"]).is_ok_and(|status| status.success());
        }
        any
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Names the tray's app ID for Windows (once per run), so its toasts show
/// as "Blueteeth". Only this user's settings are touched.
#[cfg(target_os = "windows")]
fn register_app_id() -> bool {
    static DONE: OnceLock<bool> = OnceLock::new();
    *DONE.get_or_init(|| {
        reg(&[
            "add",
            APP_ID_KEY,
            "/v",
            "DisplayName",
            "/t",
            "REG_SZ",
            "/d",
            "Blueteeth",
            "/f",
        ])
        .is_ok_and(|status| status.success())
    })
}

/// Asks a yes-or-no question in a pop-up, and waits for the answer. Where it
/// can be closed without one, that is a no.
///
/// # Errors
///
/// If it couldn't be shown.
pub fn ask(title: &str, question: &str) -> io::Result<bool> {
    #[cfg(target_os = "windows")]
    {
        let status = powershell(ASK_SCRIPT)
            .env("BLUETEETH_ASK_TITLE", title)
            .env("BLUETEETH_ASK_TEXT", question)
            .status()?;
        match status.code() {
            Some(ASKED_YES) => Ok(true),
            Some(ASKED_NO) => Ok(false),
            _ => Err(io::Error::other(format!("the pop-up ended with {status}"))),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        // The desktop's own dialog: GNOME's, then KDE's.
        let title_arg = format!("--title={title}");
        let text_arg = format!("--text={question}");
        let dialogs: [(&str, Vec<&str>); 2] = [
            (
                "zenity",
                vec!["--question", "--no-markup", &title_arg, &text_arg],
            ),
            ("kdialog", vec!["--title", title, "--yesno", question]),
        ];
        for (program, args) in dialogs {
            match Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
            {
                Ok(status) => return Ok(status.success()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        // Neither: a notification with a button.
        let output = Command::new("notify-send")
            .args([
                "--app-name=Blueteeth",
                "--icon=blueteeth",
                "--wait",
                "--action=yes=Yes",
                "--",
                title,
                question,
            ])
            .stdin(Stdio::null())
            .output()?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim() == "yes")
        } else {
            Err(io::Error::other("no program here can show a question"))
        }
    }
}

/// Closes the open questions, as the tray ends: nobody would hear an answer.
pub fn end_offers() {
    ENDING.store(true, Ordering::Release);
    let until = std::time::Instant::now() + CLOSING;
    while OPEN.load(Ordering::Acquire) > 0 && std::time::Instant::now() < until {
        std::thread::sleep(LOOK_AGAIN / 4);
    }
}

/// Asks a question that closes by itself, and waits for the answer. It
/// closes early once `still` says it's no longer asked. Where it can't have
/// buttons, a plain notification says to answer in the window, unless it may
/// be a dialog.
///
/// # Errors
///
/// If it couldn't be shown.
pub fn offer(offer: &Offer<'_>, still: &dyn Fn() -> bool) -> io::Result<Said> {
    let _open = Open::new();
    let still = &|| !ENDING.load(Ordering::Acquire) && still();
    #[cfg(target_os = "windows")]
    {
        let place = Place::take();
        let mut child = powershell(OFFER_SCRIPT)
            .env("BLUETEETH_ASK_TITLE", offer.title)
            .env("BLUETEETH_ASK_TEXT", offer.text)
            .env("BLUETEETH_ASK_YES", offer.yes)
            .env("BLUETEETH_ASK_NO", offer.no)
            .env("BLUETEETH_ASK_AFTER", offer.after)
            .env("BLUETEETH_ASK_SECONDS", offer.seconds.to_string())
            .env("BLUETEETH_ASK_PLACE", place.0.to_string())
            .spawn()?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if !still() {
                child.kill()?;
                child.wait()?;
                return Ok(Said::Nothing);
            }
            std::thread::sleep(LOOK_AGAIN);
        };
        match status.code() {
            Some(ASKED_YES) => Ok(Said::Yes),
            Some(ASKED_NO) => Ok(Said::No),
            Some(ASKED_TIME_UP) => Ok(Said::Nothing),
            _ => Err(io::Error::other(format!("the pop-up ended with {status}"))),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let after = offer.after.replace("{s}", &offer.seconds.to_string());
        let text = format!("{}\n\n{after}", offer.text);
        let until =
            std::time::Instant::now() + std::time::Duration::from_secs(offer.seconds.into());
        // A notification with buttons first: it doesn't take the keyboard.
        let args = [
            "--app-name=Blueteeth".to_owned(),
            "--icon=blueteeth".to_owned(),
            "--urgency=critical".to_owned(), // stays until it is answered
            "--wait".to_owned(),
            "--print-id".to_owned(), // to close it
            format!("--action=yes={}", offer.yes),
            format!("--action=no={}", offer.no),
            "--".to_owned(),
            offer.title.to_owned(),
            text.clone(),
        ];
        match wait_until("notify-send", &args, until, still)? {
            Some(Some((true, said))) => {
                return Ok(match said_in(&said).1 {
                    Some("yes") => Said::Yes,
                    Some("no") => Said::No,
                    _ => Said::Nothing,
                });
            }
            Some(None) => return Ok(Said::Nothing),
            Some(Some((false, _))) | None => {} // too old for buttons, or missing
        }
        if !offer.dialog {
            let text = format!("{}\n\nAnswer it in the Blueteeth window.", offer.text);
            show_notification(offer.title, &text)?;
            return Ok(Said::Nothing);
        }
        let args = [
            "--question".to_owned(),
            "--no-markup".to_owned(),
            format!("--title={}", offer.title),
            format!("--text={text}"),
            format!("--ok-label={}", offer.yes),
            format!("--cancel-label={}", offer.no),
        ];
        match wait_until("zenity", &args, until, still)? {
            Some(Some((yes, _))) => Ok(if yes { Said::Yes } else { Said::No }),
            Some(None) => Ok(Said::Nothing),
            None => Err(io::Error::other("no program here can show a question")),
        }
    }
}

/// What `notify-send --print-id --wait` printed: the notification's id, and
/// the button pressed.
#[cfg(any(test, not(target_os = "windows")))]
fn said_in(printed: &str) -> (Option<u32>, Option<&str>) {
    let mut lines = printed.lines().map(str::trim).filter(|l| !l.is_empty());
    (lines.next().and_then(|l| l.parse().ok()), lines.next())
}

/// Closes notification `id`: it's the desktop's, so it stays when the program
/// that asked for it ends. With GNOME's tool or systemd's, whichever is there.
#[cfg(not(target_os = "windows"))]
fn close_notification(id: u32) {
    const NAME: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";
    let id = id.to_string();
    let method = format!("{NAME}.CloseNotification");
    let gdbus = [
        "call",
        "--session",
        "--timeout=1",
        "--dest",
        NAME,
        "--object-path",
        PATH,
        "--method",
        &method,
        &id,
    ];
    let busctl = [
        "--user",
        "--timeout=1",
        "call",
        NAME,
        PATH,
        NAME,
        "CloseNotification",
        "u",
        &id,
    ];
    let ran = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    if !ran("gdbus", &gdbus) && !ran("busctl", &busctl) {
        log::debug!("couldn't close notification {id}");
    }
}

/// Runs `program` until `until` at the latest: whether it succeeded and what
/// it said; `Some(None)` if its time was up, `None` if it isn't installed.
/// The notification it shows, if it printed one's id, is closed with it.
#[cfg(not(target_os = "windows"))]
#[allow(clippy::option_option)] // three outcomes, used only above
fn wait_until(
    program: &str,
    args: &[String],
    until: std::time::Instant,
    still: &dyn Fn() -> bool,
) -> io::Result<Option<Option<(bool, String)>>> {
    use std::io::BufRead;
    let mut child = match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    // Read as it comes: the id is needed while it runs.
    let (send, lines) = std::sync::mpsc::channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in io::BufReader::new(out).lines().map_while(Result::ok) {
                let _ = send.send(line + "\n");
            }
        });
    }
    let mut said = String::new();
    loop {
        if let Some(status) = child.try_wait()? {
            said.extend(lines.iter()); // until its output ends
            return Ok(Some(Some((status.success(), said.trim().to_owned()))));
        }
        said.extend(lines.try_iter());
        if std::time::Instant::now() >= until || !still() {
            if let (Some(id), _) = said_in(&said) {
                close_notification(id);
            }
            child.kill()?;
            child.wait()?;
            return Ok(Some(None));
        }
        std::thread::sleep(LOOK_AGAIN);
    }
}

/// Windows' own PowerShell, about to run `script` without a window.
#[cfg(target_os = "windows")]
pub(crate) fn powershell(script: &str) -> Command {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let program = PathBuf::from(windows)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut command = Command::new(program);
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    command
}

/// Shows a notification with a title and a line of text. Returns once it
/// has been handed on; it appears a moment later.
///
/// # Errors
///
/// If it couldn't be handed on.
pub fn show_notification(title: &str, body: &str) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        if !register_app_id() {
            return Err(io::Error::other("couldn't register the notification name"));
        }
        launch(
            powershell(&TOAST_SCRIPT.replace("{APP_ID}", APP_ID))
                .env("BLUETEETH_TOAST_TITLE", title)
                .env("BLUETEETH_TOAST_BODY", body),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        launch(
            Command::new("notify-send")
                .args([
                    "--app-name=Blueteeth",
                    "--icon=blueteeth",
                    "--",
                    title,
                    body,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
    }
}

/// Whether the tray starts at sign-in.
#[must_use]
pub fn autostart_enabled() -> bool {
    #[cfg(target_os = "windows")]
    {
        reg(&["query", RUN_KEY, "/v", RUN_VALUE]).is_ok_and(|status| status.success())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let user = user_autostart_dir(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )
        .and_then(|dir| std::fs::read_to_string(dir.join(AUTOSTART_FILE)).ok());
        let system =
            std::fs::read_to_string(Path::new(SYSTEM_AUTOSTART_DIR).join(AUTOSTART_FILE)).ok();
        xdg_autostart_enabled(user.as_deref(), system.as_deref())
    }
}

/// Moves the sign-in entry from its name before the rename to Blueteeth
/// (docs/rename.md) to the new one, keeping whether it is on. `Ok(true)`
/// if there was one to move.
///
/// # Errors
///
/// If it couldn't be moved.
pub fn migrate_autostart() -> io::Result<bool> {
    #[cfg(target_os = "windows")]
    {
        let old = OLD_RUN_VALUES.iter().any(|value| {
            reg(&["query", RUN_KEY, "/v", value]).is_ok_and(|status| status.success())
        });
        if !old {
            return Ok(false);
        }
        // An old entry means it was on; writing the new one removes it.
        set_autostart(true)?;
        Ok(true)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let Some(dir) = user_autostart_dir(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        ) else {
            return Ok(false);
        };
        let mut any = false;
        for name in crate::rename::OLD_AUTOSTART_FILES {
            let old = dir.join(name);
            let Ok(text) = std::fs::read_to_string(&old) else {
                continue;
            };
            if !dir.join(AUTOSTART_FILE).exists() {
                set_autostart(autostart_entry_enabled(&text))?;
            }
            std::fs::remove_file(old)?;
            any = true;
        }
        Ok(any)
    }
}

/// Makes the tray start at sign-in, or stops it doing so. Only this user's
/// sign-in is affected; no admin rights are needed.
///
/// # Errors
///
/// If the setting couldn't be changed.
pub fn set_autostart(enabled: bool) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let status = if enabled {
            let exe = std::env::current_exe()?;
            let quoted = format!("\"{}\"", exe.display());
            reg(&[
                "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &quoted, "/f",
            ])?
        } else {
            reg(&["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])?
        };
        // The old names' entries go either way (they may not be there).
        for value in OLD_RUN_VALUES {
            let _ = reg(&["delete", RUN_KEY, "/v", value, "/f"]);
        }
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("reg.exe failed ({status})")))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let dir = user_autostart_dir(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )
        .ok_or_else(|| io::Error::other("no home folder for the autostart entry"))?;
        std::fs::create_dir_all(&dir)?;
        let exe = installed_path(std::env::current_exe()?);
        std::fs::write(dir.join(AUTOSTART_FILE), autostart_entry(&exe, enabled))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn one_tray_at_a_time_holds_the_claim() {
        let name = format!("blueteeth-tray-test-{}.lock", std::process::id());
        let path = std::env::temp_dir().join(name);
        let first = claim_file(&path);
        assert!(first.is_some());
        assert!(claim_file(&path).is_none(), "already shown");
        give_up(first);
        assert!(claim_file(&path).is_some(), "free again");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_notifications_id_and_answer_are_read() {
        assert_eq!(said_in("42\nyes\n"), (Some(42), Some("yes")));
        assert_eq!(said_in("42\n"), (Some(42), None), "not answered");
        assert_eq!(said_in(""), (None, None));
    }

    #[test]
    fn sc_query_state_is_read() {
        let text = "SERVICE_NAME: Blueteeth\r\n        TYPE               : 10  WIN32_OWN_PROCESS\r\n        STATE              : 4  RUNNING\r\n";
        assert_eq!(parse_sc_state(text), Some(4));
        assert_eq!(parse_sc_state("STATE : 1  STOPPED"), Some(1));
        assert_eq!(parse_sc_state("no such service"), None);
    }

    #[test]
    fn edge_is_looked_for_in_both_program_files_folders() {
        let found = edge_candidates(Some("x86"), Some("pf"));
        assert_eq!(found.len(), 2);
        assert!(found[0].starts_with("x86"));
        assert!(found[1].starts_with("pf"));
        assert!(found[0].ends_with("msedge.exe"));
        assert_eq!(edge_candidates(None, Some("")), Vec::<PathBuf>::new());
    }

    #[test]
    fn the_service_is_looked_for_beside_the_tray() {
        let service = service_beside(Path::new("app").join("blueteeth-tray.exe").as_path());
        let name = if cfg!(target_os = "windows") {
            "blueteeth-service.exe"
        } else {
            "blueteeth-service"
        };
        assert_eq!(service, Path::new("app").join(name));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn one_tray_at_a_time_and_the_next_after_it_ends() {
        let name = format!("blueteeth-tray-test-{}", std::process::id());
        let first = claim_name(&name);
        assert!(first.is_some());
        assert!(claim_name(&name).is_none(), "already shown");
        drop(first);
        assert!(claim_name(&name).is_some(), "free again");
    }

    #[test]
    fn autostart_entries_start_or_hide() {
        let on = autostart_entry(Path::new("/usr/bin/blueteeth-tray"), true);
        assert!(on.starts_with("[Desktop Entry]\n"));
        assert!(on.contains("Exec=\"/usr/bin/blueteeth-tray\"\n"));
        assert!(autostart_entry_enabled(&on));
        let off = autostart_entry(Path::new("/usr/bin/blueteeth-tray"), false);
        assert!(off.contains("Hidden=true\n"));
        assert!(!autostart_entry_enabled(&off));
        let odd = autostart_entry(Path::new("/opt/a \"b\""), true);
        assert!(odd.contains(r#"Exec="/opt/a \"b\"""#));
    }

    #[test]
    fn autostart_after_an_upgrade_starts_the_new_program() {
        let replaced = PathBuf::from("/usr/bin/blueteeth-tray (deleted)");
        assert_eq!(
            installed_path(replaced),
            Path::new("/usr/bin/blueteeth-tray")
        );
        let kept = PathBuf::from("/usr/bin/blueteeth-tray");
        assert_eq!(installed_path(kept.clone()), kept);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::unwrap_used)] // tests fail loudly by design
    fn programs_started_are_waited_for() {
        let name = format!("blueteeth-launch-{}", std::process::id());
        let program = std::env::temp_dir().join(&name);
        std::os::unix::fs::symlink("/bin/true", &program).unwrap();
        launch(&mut Command::new(&program)).unwrap();
        // An ended program not waited for stays in /proc, a child of ours.
        let left = || {
            std::fs::read_dir("/proc")
                .unwrap()
                .flatten()
                .filter_map(|p| std::fs::read_to_string(p.path().join("stat")).ok())
                .any(|stat| stat.contains(&format!("({})", &name[..15])))
        };
        let gone = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            !left()
        });
        let _ = std::fs::remove_file(program);
        assert!(gone);
    }

    #[test]
    fn the_users_autostart_entry_wins_over_the_packages() {
        let on = "[Desktop Entry]\nExec=blueteeth-tray\n";
        let off = "[Desktop Entry]\nHidden=true\n";
        assert!(xdg_autostart_enabled(None, Some(on)));
        assert!(!xdg_autostart_enabled(Some(off), Some(on)));
        assert!(xdg_autostart_enabled(Some(on), None));
        assert!(!xdg_autostart_enabled(None, None));
        assert!(!xdg_autostart_enabled(
            Some("X-GNOME-Autostart-enabled=false"),
            Some(on)
        ));
    }

    #[test]
    fn the_autostart_folder_follows_xdg_config_home() {
        let absolute = if cfg!(windows) { "C:\\cfg" } else { "/cfg" };
        let dir = user_autostart_dir(Some(absolute.into()), Some("home".into()));
        assert_eq!(dir, Some(PathBuf::from(absolute).join("autostart")));
        let relative = user_autostart_dir(Some("cfg".into()), Some("home".into()));
        assert_eq!(
            relative,
            Some(PathBuf::from("home").join(".config").join("autostart"))
        );
        assert_eq!(user_autostart_dir(None, None), None);
    }

    #[test]
    #[allow(clippy::unwrap_used)] // tests fail loudly by design
    fn programs_are_found_on_the_path() {
        let dir = std::env::temp_dir().join(format!("blueteeth-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("chromium"), "").unwrap();
        let path = std::env::join_paths([PathBuf::from("nowhere"), dir.clone()]).unwrap();
        assert_eq!(find_on_path("chromium", &path), Some(dir.join("chromium")));
        assert_eq!(find_on_path("google-chrome", &path), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
